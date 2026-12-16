//! Standard-codec access units over WebTransport (`transport-webtransport.md` §Video, §Loss
//! recovery, §FEC): fragments back into access units, released to the decoder in `frame_seq`
//! order, with XOR FEC first, then NACK and one timed repeat, the late rule, keyframe requests
//! and recovery frames (amendment 96).
//!
//! A pure state machine on explicit `Instant`s: the session feeds it datagrams and ticks and
//! carries out the events it returns.

use crate::timing::{Duration, Instant};

use super::wire::{after16, FecHeader, VideoHeader, FLAG_KEYFRAME, FLAG_RECOVERY};

/// Frames held at once; past it the oldest counts as late.
pub const MAX_HELD_FRAMES: usize = 64;
/// Bytes held across every frame, fragments and repairs together. Without it 64 frames of 4096
/// full fragments could hold about 350 MB; past it the oldest frames are dropped as late.
pub const MAX_HELD_BYTES: usize = 32 << 20;
/// The largest access unit accepted, in fragments (a `frag_count` above it is refused).
pub const MAX_FRAGMENTS: u16 = 4096;
/// An incomplete frame with no fragment for this long is late, whatever its NACKs.
pub const STALE_AFTER: Duration = Duration::from_millis(250);
/// The round trip assumed until one is measured.
pub const DEFAULT_RTT: Duration = Duration::from_millis(30);
/// Added to the round trip before a NACK counts as unanswered.
pub const NACK_MARGIN: Duration = Duration::from_millis(10);
/// §Loss recovery 4: while repairs arrive, a gap's first NACK may wait this long for one.
pub const FEC_HOLD: Duration = Duration::from_millis(8);
/// Repairs count as arriving when one came within this long.
pub const FEC_ACTIVE: Duration = Duration::from_secs(1);
/// §NACK: at most 32 ranges per message.
pub const MAX_NACK_RANGES: usize = 32;
/// While waiting for a keyframe, one request per this long.
pub const KEYFRAME_REPEAT: Duration = Duration::from_millis(150);

/// A whole access unit for the decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub config_id: u8,
    pub frame_seq: u16,
    pub keyframe: bool,
    /// A recovery frame (amendment 96), given to the decoder as a delta.
    pub recovery: bool,
    pub ts_90khz: u32,
    pub capture_us: u64,
    pub data: Vec<u8>,
}

/// What the session must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuEvent {
    Decode(AccessUnit),
    Nack {
        frame_seq: u16,
        frags: Vec<(u16, u16)>,
    },
    KeyframeRequest {
        reason: &'static str,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuCounters {
    pub fragments: u64,
    pub rebuilt_by_fec: u64,
    pub nacks: u64,
    pub late_frames: u64,
    pub skipped_waiting_keyframe: u64,
    pub released: u64,
}

#[derive(Debug, Clone)]
struct Repair {
    first_frag: u16,
    count: u8,
    stride: u8,
    length_xor: u16,
    payload: Vec<u8>,
}

impl Repair {
    /// The fragments this repair's group covers.
    fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.count as usize).map(|i| self.first_frag as usize + i * self.stride as usize)
    }
}

#[derive(Debug)]
struct Held {
    frame_seq: u16,
    config_id: u8,
    flags: u8,
    ts_90khz: u32,
    capture_us: u64,
    frags: Vec<Option<Vec<u8>>>,
    have: u16,
    first_arrival: Instant,
    last_arrival: Instant,
    /// When a gap was first seen.
    missing_since: Option<Instant>,
    nack_at: Option<Instant>,
    repeated_at: Option<Instant>,
    late: bool,
    repairs: Vec<Repair>,
    /// For each fragment, the repairs (indices into `repairs`) whose group covers it: a new
    /// fragment only ever completes those, so `try_fec` looks at them and no others.
    covers: Vec<Vec<u16>>,
    /// Fragment and repair payload bytes held for this frame.
    bytes: usize,
}

impl Held {
    fn complete(&self) -> bool {
        self.have as usize == self.frags.len()
    }
    fn missing_ranges(&self, upto: usize) -> Vec<(u16, u16)> {
        let mut out: Vec<(u16, u16)> = Vec::new();
        for (i, f) in self.frags.iter().enumerate().take(upto) {
            if f.is_none() {
                match out.last_mut() {
                    Some((_, end)) if *end as usize + 1 == i => *end = i as u16,
                    _ => out.push((i as u16, i as u16)),
                }
            }
        }
        out.truncate(MAX_NACK_RANGES);
        out
    }
    /// The highest fragment index received.
    fn highest(&self) -> Option<usize> {
        self.frags.iter().rposition(Option::is_some)
    }
}

/// One connection's standard-codec reassembly.
#[derive(Debug)]
pub struct Reassembler {
    held: Vec<Held>,
    next: Option<u16>,
    waiting_keyframe: bool,
    keyframe_asked: Option<Instant>,
    decoded: Option<u16>,
    rtt: Duration,
    last_repair: Option<Instant>,
    pub counters: AuCounters,
}

impl Default for Reassembler {
    fn default() -> Self {
        Reassembler {
            held: Vec::new(),
            next: None,
            waiting_keyframe: true,
            keyframe_asked: None,
            decoded: None,
            rtt: DEFAULT_RTT,
            last_repair: None,
            counters: AuCounters::default(),
        }
    }
}

impl Reassembler {
    pub fn set_rtt(&mut self, rtt: Duration) {
        self.rtt = rtt.max(Duration::from_millis(1));
    }

    /// §Feedback `decoded`: the newest frame given to the decoder with everything it depends on.
    pub fn decoded(&self) -> Option<u16> {
        self.decoded
    }

    /// The decoder was configured, restarted or failed: nothing it holds counts any more.
    pub fn decoder_reset(&mut self) {
        self.decoded = None;
        self.waiting_keyframe = true;
    }

    fn find(&mut self, h: &VideoHeader, now: Instant) -> Option<usize> {
        if let Some(i) = self.held.iter().position(|f| f.frame_seq == h.frame_seq) {
            return Some(i);
        }
        if self.next.is_some_and(|n| after16(n, h.frame_seq)) || h.frag_count > MAX_FRAGMENTS {
            return None; // already released or skipped, or absurd
        }
        if self.held.len() >= MAX_HELD_FRAMES {
            return None;
        }
        self.held.push(Held {
            frame_seq: h.frame_seq,
            config_id: h.config_id,
            flags: h.flags & !super::wire::FLAG_RETRANSMIT,
            ts_90khz: h.ts_90khz,
            capture_us: h.capture_us,
            frags: vec![None; h.frag_count as usize],
            have: 0,
            first_arrival: now,
            last_arrival: now,
            missing_since: None,
            nack_at: None,
            repeated_at: None,
            late: false,
            repairs: Vec::new(),
            covers: Vec::new(),
            bytes: 0,
        });
        self.held.sort_by(|a, b| {
            if a.frame_seq == b.frame_seq {
                std::cmp::Ordering::Equal
            } else if after16(a.frame_seq, b.frame_seq) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        });
        if self.next.is_none() {
            self.next = Some(self.held[0].frame_seq);
        }
        self.held.iter().position(|f| f.frame_seq == h.frame_seq)
    }

    /// One video fragment.
    pub fn push_fragment(&mut self, h: &VideoHeader, payload: &[u8], now: Instant) -> Vec<AuEvent> {
        self.counters.fragments += 1;
        if let Some(i) = self.find(h, now) {
            let f = &mut self.held[i];
            let at = h.frag_index as usize;
            if f.frags.len() == h.frag_count as usize
                && f.frags.get(at).is_some_and(Option::is_none)
            {
                f.frags[at] = Some(payload.to_vec());
                f.have += 1;
                f.bytes += payload.len();
                f.last_arrival = now;
                let candidates = f.covers.get(at).cloned().unwrap_or_default();
                Self::try_fec(f, &mut self.counters, candidates);
            }
        }
        self.tick(now)
    }

    /// One FEC repair datagram. A frame keeps at most one repair per fragment, and a repair
    /// that repeats one it holds (same group) is ignored, so a flood cannot grow it.
    pub fn push_fec(&mut self, h: &FecHeader, payload: &[u8], now: Instant) -> Vec<AuEvent> {
        self.last_repair = Some(now);
        if let Some(f) = self.held.iter_mut().find(|f| f.frame_seq == h.frame_seq) {
            let duplicate = f
                .repairs
                .iter()
                .any(|r| (r.first_frag, r.count, r.stride) == (h.first_frag, h.count, h.stride));
            if !f.complete() && !duplicate && f.repairs.len() < f.frags.len() {
                let repair = Repair {
                    first_frag: h.first_frag,
                    count: h.count,
                    stride: h.stride,
                    length_xor: h.length_xor,
                    payload: payload.to_vec(),
                };
                let index = f.repairs.len() as u16;
                // A group reaching past the frame never completes anything: it is kept (it
                // counts against the cap) but not indexed.
                if repair.indices().all(|i| i < f.frags.len()) {
                    if f.covers.is_empty() {
                        f.covers = vec![Vec::new(); f.frags.len()];
                    }
                    for i in repair.indices() {
                        f.covers[i].push(index);
                    }
                }
                f.repairs.push(repair);
                f.bytes += payload.len();
                Self::try_fec(f, &mut self.counters, vec![index]);
            }
        }
        self.tick(now)
    }

    /// Payload bytes held across every frame.
    pub fn held_bytes(&self) -> usize {
        self.held.iter().map(|f| f.bytes).sum()
    }

    /// Drops the oldest frames while the held bytes exceed [`MAX_HELD_BYTES`]: each counts as
    /// a late frame, and a lost reference waits for a keyframe.
    fn enforce_budget(&mut self, out: &mut Vec<AuEvent>, now: Instant) {
        while self.held_bytes() > MAX_HELD_BYTES && !self.held.is_empty() {
            let f = self.held.remove(0);
            self.counters.late_frames += 1;
            if f.flags & super::wire::FLAG_DISCARDABLE == 0 {
                self.lost_reference(out, now);
            }
            self.next = Some(f.frame_seq.wrapping_add(1));
        }
    }

    /// Rebuilds what the repairs in `queue` can, and then what each rebuilt fragment's own
    /// repairs can, until nothing more completes. Only repairs touched by the change are
    /// looked at, so a fragment costs the groups covering it, not every repair the frame holds.
    fn try_fec(f: &mut Held, counters: &mut AuCounters, mut queue: Vec<u16>) {
        while let Some(ri) = queue.pop() {
            if f.complete() {
                return;
            }
            let r = &f.repairs[ri as usize];
            if r.indices().any(|i| i >= f.frags.len()) {
                continue;
            }
            let mut missing = None;
            let mut gaps = 0usize;
            for i in r.indices() {
                if f.frags[i].is_none() {
                    gaps += 1;
                    missing = Some(i);
                }
            }
            let (1, Some(missing)) = (gaps, missing) else {
                continue;
            };
            let mut data = r.payload.clone();
            let mut len = r.length_xor;
            for i in r.indices() {
                if let Some(p) = &f.frags[i] {
                    len ^= p.len() as u16;
                    if p.len() > data.len() {
                        data.resize(p.len(), 0);
                    }
                    for (d, s) in data.iter_mut().zip(p) {
                        *d ^= s;
                    }
                }
            }
            if len as usize > data.len() {
                continue;
            }
            data.truncate(len as usize);
            f.bytes += data.len();
            f.frags[missing] = Some(data);
            f.have += 1;
            counters.rebuilt_by_fec += 1;
            queue.extend(f.covers[missing].iter().copied().filter(|&o| o != ri));
        }
    }

    /// `nack_miss`: the agent no longer holds those fragments, so the frame is late.
    pub fn nack_miss(&mut self, frame_seq: u16, now: Instant) -> Vec<AuEvent> {
        if let Some(f) = self.held.iter_mut().find(|f| f.frame_seq == frame_seq) {
            if !f.complete() {
                f.late = true;
            }
        }
        self.tick(now)
    }

    /// Timers: NACKs and their repeat, the late rule, and in-order release.
    pub fn tick(&mut self, now: Instant) -> Vec<AuEvent> {
        let mut out = Vec::new();
        let wait = self.rtt + NACK_MARGIN;
        let fec_active = self
            .last_repair
            .is_some_and(|t| now.duration_since(t) < FEC_ACTIVE);
        let newest_seq = self.held.last().map(|f| f.frame_seq);
        for f in &mut self.held {
            if f.complete() || f.late {
                continue;
            }
            // §Loss recovery 1: a gap is a missing fragment with a later one, of this frame or a
            // later frame, already here.
            let later_frame = newest_seq.is_some_and(|n| after16(n, f.frame_seq));
            let upto = if later_frame {
                f.frags.len()
            } else {
                f.highest().unwrap_or(0)
            };
            let gaps = f.missing_ranges(upto);
            if gaps.is_empty() {
                continue;
            }
            let since = *f.missing_since.get_or_insert(now);
            match (f.nack_at, f.repeated_at) {
                (None, _) => {
                    let hold = fec_active && !later_frame && now.duration_since(since) < FEC_HOLD;
                    if !hold {
                        f.nack_at = Some(now);
                        self.counters.nacks += 1;
                        out.push(AuEvent::Nack {
                            frame_seq: f.frame_seq,
                            frags: gaps,
                        });
                    }
                }
                (Some(t), None) if now.duration_since(t) >= wait => {
                    f.repeated_at = Some(now);
                    self.counters.nacks += 1;
                    out.push(AuEvent::Nack {
                        frame_seq: f.frame_seq,
                        frags: gaps,
                    });
                }
                (Some(_), Some(t)) if now.duration_since(t) >= wait => f.late = true,
                _ => {}
            }
            if now.duration_since(f.last_arrival) >= STALE_AFTER {
                f.late = true;
            }
        }
        out.extend(self.release(now));
        self.enforce_budget(&mut out, now);
        out
    }

    fn release(&mut self, now: Instant) -> Vec<AuEvent> {
        let mut out = Vec::new();
        while let Some(head) = self.held.first() {
            let next = self.next.unwrap_or(head.frame_seq);
            if head.frame_seq != next {
                // Frame `next` has not arrived at all, and a NACK cannot ask for a frame whose
                // fragment count is unknown. Allow one round trip for reordering after a later
                // frame shows up, then treat it as a late frame something depends on.
                if now.duration_since(head.first_arrival) < self.rtt + NACK_MARGIN {
                    break;
                }
                self.counters.late_frames += 1;
                let seq = head.frame_seq;
                self.lost_reference(&mut out, now);
                self.next = Some(seq);
                continue;
            }
            if head.late {
                let f = self.held.remove(0);
                self.counters.late_frames += 1;
                if f.flags & super::wire::FLAG_DISCARDABLE == 0 {
                    self.lost_reference(&mut out, now);
                }
                self.next = Some(f.frame_seq.wrapping_add(1));
                continue;
            }
            if !head.complete() {
                break;
            }
            let f = self.held.remove(0);
            self.next = Some(f.frame_seq.wrapping_add(1));
            let keyframe = f.flags & FLAG_KEYFRAME != 0;
            let recovery = f.flags & FLAG_RECOVERY != 0;
            if self.waiting_keyframe {
                let usable = keyframe || (recovery && self.decoded.is_some());
                if !usable {
                    self.counters.skipped_waiting_keyframe += 1;
                    self.ask_keyframe(&mut out, now, "late");
                    continue;
                }
                self.waiting_keyframe = false;
            }
            self.decoded = Some(f.frame_seq);
            self.counters.released += 1;
            out.push(AuEvent::Decode(AccessUnit {
                config_id: f.config_id,
                frame_seq: f.frame_seq,
                keyframe,
                recovery,
                ts_90khz: f.ts_90khz,
                capture_us: f.capture_us,
                data: f.frags.into_iter().flatten().flatten().collect(),
            }));
        }
        out
    }

    /// A frame something depends on is gone: wait for a keyframe (or a recovery frame).
    fn lost_reference(&mut self, out: &mut Vec<AuEvent>, now: Instant) {
        self.waiting_keyframe = true;
        self.keyframe_asked = None;
        self.ask_keyframe(out, now, "late");
    }

    fn ask_keyframe(&mut self, out: &mut Vec<AuEvent>, now: Instant, reason: &'static str) {
        if self
            .keyframe_asked
            .is_none_or(|t| now.duration_since(t) >= KEYFRAME_REPEAT)
        {
            self.keyframe_asked = Some(now);
            out.push(AuEvent::KeyframeRequest { reason });
        }
    }

    /// Asks for the first keyframe of a configuration (`startup`), once.
    pub fn startup(&mut self, now: Instant) -> Vec<AuEvent> {
        let mut out = Vec::new();
        if self.decoded.is_none() && self.held.is_empty() {
            self.ask_keyframe(&mut out, now, "startup");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webtransport::wire::FLAG_DISCARDABLE;

    fn h(frame_seq: u16, frag_index: u16, frag_count: u16, flags: u8) -> VideoHeader {
        VideoHeader {
            pkt_seq: 0,
            flags,
            config_id: 0,
            frame_seq,
            frag_index,
            frag_count,
            ts_90khz: 0,
            capture_us: 0,
        }
    }

    fn decoded(ev: &[AuEvent]) -> Vec<u16> {
        ev.iter()
            .filter_map(|e| match e {
                AuEvent::Decode(au) => Some(au.frame_seq),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn fragments_join_in_order_and_release_in_frame_order() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        assert!(decoded(&r.push_fragment(&h(10, 1, 2, FLAG_KEYFRAME), b"cd", t)).is_empty());
        let ev = r.push_fragment(&h(10, 0, 2, FLAG_KEYFRAME), b"ab", t);
        let AuEvent::Decode(au) = &ev[0] else {
            panic!("{ev:?}")
        };
        assert_eq!(
            (au.frame_seq, au.data.as_slice(), au.keyframe),
            (10, &b"abcd"[..], true)
        );
        // Frame 12 completes before 11: it waits.
        assert!(decoded(&r.push_fragment(&h(12, 0, 1, 0), b"z", t)).is_empty());
        assert_eq!(
            decoded(&r.push_fragment(&h(11, 0, 1, 0), b"y", t)),
            vec![11, 12]
        );
        assert_eq!(r.decoded(), Some(12));
    }

    #[test]
    fn a_gap_is_nacked_once_then_repeated_then_late_and_a_keyframe_is_asked() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(1, 0, 1, FLAG_KEYFRAME), b"k", t);
        let ev = r.push_fragment(&h(2, 2, 3, 0), b"c", t);
        assert_eq!(
            ev,
            vec![AuEvent::Nack {
                frame_seq: 2,
                frags: vec![(0, 1)]
            }]
        );
        assert!(r.tick(t + Duration::from_millis(5)).is_empty());
        let ev = r.tick(t + DEFAULT_RTT + NACK_MARGIN);
        assert_eq!(
            ev,
            vec![AuEvent::Nack {
                frame_seq: 2,
                frags: vec![(0, 1)]
            }]
        );
        let ev = r.tick(t + 2 * (DEFAULT_RTT + NACK_MARGIN));
        assert_eq!(ev, vec![AuEvent::KeyframeRequest { reason: "late" }]);
        // Deltas are dropped until the keyframe.
        assert!(
            decoded(&r.push_fragment(&h(3, 0, 1, 0), b"d", t + Duration::from_millis(90)))
                .is_empty()
        );
        assert_eq!(
            decoded(&r.push_fragment(
                &h(4, 0, 1, FLAG_KEYFRAME),
                b"k",
                t + Duration::from_millis(95)
            )),
            vec![4]
        );
        assert!(r.counters.skipped_waiting_keyframe >= 1);
    }

    #[test]
    fn a_late_discardable_frame_needs_no_keyframe() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(1, 0, 1, FLAG_KEYFRAME), b"k", t);
        r.push_fragment(&h(2, 1, 2, FLAG_DISCARDABLE), b"x", t);
        let ev = r.nack_miss(2, t);
        assert!(
            !ev.iter()
                .any(|e| matches!(e, AuEvent::KeyframeRequest { .. })),
            "{ev:?}"
        );
        assert_eq!(decoded(&r.push_fragment(&h(3, 0, 1, 0), b"y", t)), vec![3]);
    }

    /// XOR of `parts` as a repair payload and its `length_xor`.
    fn xor(parts: &[&[u8]]) -> (Vec<u8>, u16) {
        let mut out = Vec::new();
        let mut len = 0u16;
        for p in parts {
            len ^= p.len() as u16;
            if p.len() > out.len() {
                out.resize(p.len(), 0);
            }
            for (d, s) in out.iter_mut().zip(p.iter()) {
                *d ^= s;
            }
        }
        (out, len)
    }

    /// A fragment rebuilt from one repair completes the next group that covers it, through
    /// the per-fragment index: two missing fragments, two overlapping groups.
    #[test]
    fn a_rebuilt_fragment_completes_the_groups_that_cover_it() {
        let frags: [&[u8]; 4] = [b"zero", b"one", b"two22", b"3"];
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(0, 2, 4, FLAG_KEYFRAME), frags[2], t);
        r.push_fragment(&h(0, 3, 4, FLAG_KEYFRAME), frags[3], t);
        let group = |first: u16, count: u8, length_xor: u16| FecHeader {
            pkt_seq: 0,
            scheme: 1,
            frame_seq: 0,
            first_frag: first,
            count,
            stride: 1,
            length_xor,
        };
        // Covers 0 and 1, both missing: nothing yet.
        let (a, a_len) = xor(&frags[0..2]);
        r.push_fec(&group(0, 2, a_len), &a, t);
        assert_eq!(r.counters.rebuilt_by_fec, 0);
        // Covers 1 and 2: rebuilds 1, which leaves the first group one short: it rebuilds 0.
        let (b, b_len) = xor(&frags[1..3]);
        let ev = r.push_fec(&group(1, 2, b_len), &b, t);
        assert_eq!(r.counters.rebuilt_by_fec, 2);
        let au = ev
            .iter()
            .find_map(|e| match e {
                AuEvent::Decode(au) => Some(au.data.clone()),
                _ => None,
            })
            .expect("the frame completes");
        assert_eq!(au, frags.concat());
    }

    #[test]
    fn xor_fec_rebuilds_one_missing_fragment_without_a_nack() {
        let frags: [&[u8]; 3] = [b"hello", b"wor", b"ld!!"];
        let mut repair = vec![0u8; 5];
        let mut len_xor = 0u16;
        for f in frags {
            len_xor ^= f.len() as u16;
            for (d, s) in repair.iter_mut().zip(f) {
                *d ^= s;
            }
        }
        let fec = FecHeader {
            pkt_seq: 0,
            scheme: 1,
            frame_seq: 1,
            first_frag: 0,
            count: 3,
            stride: 1,
            length_xor: len_xor,
        };
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fec(
            &FecHeader {
                frame_seq: 0,
                ..fec
            },
            &[0],
            t,
        ); // repairs are arriving
        r.push_fragment(&h(1, 0, 3, FLAG_KEYFRAME), frags[0], t);
        let ev = r.push_fragment(&h(1, 2, 3, FLAG_KEYFRAME), frags[2], t);
        assert!(ev.is_empty(), "the first NACK waits for the repair: {ev:?}");
        let ev = r.push_fec(&fec, &repair, t + Duration::from_millis(1));
        let AuEvent::Decode(au) = &ev[0] else {
            panic!("{ev:?}")
        };
        assert_eq!(au.data, b"helloworld!!");
        assert_eq!(r.counters.rebuilt_by_fec, 1);
        assert_eq!(r.counters.nacks, 0);
    }

    #[test]
    fn a_recovery_frame_resumes_a_decoder_that_has_decoded() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(1, 0, 1, FLAG_KEYFRAME), b"k", t);
        r.push_fragment(&h(2, 1, 2, 0), b"x", t);
        let ev = r.nack_miss(2, t);
        assert!(ev.contains(&AuEvent::KeyframeRequest { reason: "late" }));
        assert_eq!(r.decoded(), Some(1), "decoded stays while waiting");
        let ev = r.push_fragment(&h(3, 0, 1, FLAG_RECOVERY), b"r", t);
        let AuEvent::Decode(au) = &ev[0] else {
            panic!("{ev:?}")
        };
        assert!(au.recovery);
        // After a decoder reset, a recovery frame cannot be used.
        r.decoder_reset();
        assert!(decoded(&r.push_fragment(&h(4, 0, 1, FLAG_RECOVERY), b"r", t)).is_empty());
    }

    #[test]
    fn a_frame_that_never_arrived_is_skipped_once_the_next_goes_stale() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(1, 0, 1, FLAG_KEYFRAME), b"k", t);
        // Frame 2 is entirely lost; 3 is complete.
        assert!(decoded(&r.push_fragment(&h(3, 0, 1, 0), b"d", t)).is_empty());
        assert!(
            r.tick(t + Duration::from_millis(5)).is_empty(),
            "reordering gets a round trip"
        );
        let ev = r.tick(t + DEFAULT_RTT + NACK_MARGIN);
        assert!(
            ev.contains(&AuEvent::KeyframeRequest { reason: "late" }),
            "{ev:?}"
        );
    }

    fn fec(frame_seq: u16, first_frag: u16, count: u8, stride: u8) -> FecHeader {
        FecHeader {
            pkt_seq: 0,
            scheme: 1,
            frame_seq,
            first_frag,
            count,
            stride,
            length_xor: 0,
        }
    }

    #[test]
    fn a_frame_keeps_at_most_one_repair_per_fragment_and_ignores_repeats() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(1, 0, 1, FLAG_KEYFRAME), b"k", t);
        r.push_fragment(&h(2, 0, 4, 0), b"a", t);
        for _ in 0..100 {
            r.push_fec(&fec(2, 8, 2, 1), &[0; 1000], t);
        }
        assert_eq!(r.held[0].repairs.len(), 1, "a repeated group is ignored");
        for first in 0..1000u16 {
            r.push_fec(&fec(2, 100 + first, 2, 1), &[0; 1000], t);
        }
        assert_eq!(r.held[0].repairs.len(), 4, "capped at frag_count");
        assert!(r.held_bytes() <= 5 * 1000 + 1);
    }

    #[test]
    fn held_bytes_stay_under_the_budget_and_the_oldest_frames_go_late() {
        let mut r = Reassembler::default();
        let t = Instant::now();
        r.push_fragment(&h(1, 0, 1, FLAG_KEYFRAME), b"k", t);
        let big = vec![7u8; 64 << 10];
        let mut asked = false;
        // 40 frames of 19 of 20 fragments, 64 KiB each: about 48 MB without the budget.
        for seq in 2..42u16 {
            for frag in 0..19 {
                let ev = r.push_fragment(&h(seq, frag, 20, 0), &big, t);
                asked |= ev.contains(&AuEvent::KeyframeRequest { reason: "late" });
                assert!(r.held_bytes() <= MAX_HELD_BYTES, "{}", r.held_bytes());
            }
        }
        assert!(r.counters.late_frames > 0);
        assert!(asked, "dropping a reference frame asks for a keyframe");
        assert!(r.held.len() < 40);
    }

    /// Random headers, fragments and repairs never panic the reassembler or break its bounds,
    /// and every access unit it releases is in `frame_seq` order.
    #[test]
    fn the_reassembler_holds_its_bounds_on_arbitrary_input() {
        let mut rng = crate::test_rng::Rng::new(0x5eed_0002);
        for round in 0..20 {
            let mut r = Reassembler::default();
            let mut t = Instant::now();
            let mut last: Option<u16> = None;
            for _ in 0..2000 {
                t += Duration::from_micros(rng.below(20_000) as u64);
                let seq = rng.below(24) as u16 + round * 3000;
                let ev = match rng.below(6) {
                    0 => {
                        let first = rng.below(12) as u16;
                        let h = fec(seq, first, 2 + rng.below(4) as u8, 1 + rng.below(3) as u8);
                        let n = rng.below(40);
                        r.push_fec(
                            &FecHeader {
                                length_xor: rng.u32() as u16,
                                ..h
                            },
                            &rng.bytes(n),
                            t,
                        )
                    }
                    1 => r.nack_miss(seq, t),
                    2 => r.tick(t),
                    _ => {
                        let count = 1 + rng.below(8) as u16;
                        let index = rng.below(count as usize) as u16;
                        let flags = if rng.chance(8) { FLAG_KEYFRAME } else { 0 };
                        let n = rng.below(40);
                        r.push_fragment(&h(seq, index, count, flags), &rng.bytes(n), t)
                    }
                };
                for seq in decoded(&ev) {
                    if let Some(prev) = last {
                        assert!(after16(seq, prev), "{seq} released after {prev}");
                    }
                    last = Some(seq);
                }
                assert!(r.held.len() <= MAX_HELD_FRAMES);
                assert!(r.held_bytes() <= MAX_HELD_BYTES);
                for f in &r.held {
                    assert!(f.repairs.len() <= f.frags.len());
                    assert_eq!(f.have as usize, f.frags.iter().flatten().count());
                }
            }
        }
    }
}
