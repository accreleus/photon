//! Audio datagrams (`transport-webtransport.md` §Audio, §Audio redundancy): a packet and its
//! repeat on `0x06` are the same packet. The first copy is taken; a later copy, or a copy of a
//! packet already played past, is dropped.

use super::wire::{after16, AudioHeader};

/// Packets behind the newest one taken that still count as playable.
pub const WINDOW: u16 = 64;

/// One Opus packet for the decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPacket {
    pub packet_seq: u16,
    pub ts_48khz: u32,
    pub capture_us: u64,
    pub opus: Vec<u8>,
    /// It came from the redundancy channel (its original was lost or late).
    pub from_copy: bool,
}

#[derive(Debug, Default)]
pub struct AudioDeduper {
    newest: Option<u16>,
    /// Bit `i` set: `newest - i` was taken.
    taken: u64,
    pub duplicates: u64,
    pub recovered_by_copy: u64,
}

impl AudioDeduper {
    pub fn accept(&mut self, h: &AudioHeader, opus: &[u8]) -> Option<AudioPacket> {
        let seq = h.packet_seq;
        match self.newest {
            None => {
                self.newest = Some(seq);
                self.taken = 1;
            }
            Some(n) if after16(seq, n) => {
                let shift = seq.wrapping_sub(n);
                self.taken = if shift >= 64 { 0 } else { self.taken << shift };
                self.taken |= 1;
                self.newest = Some(seq);
            }
            Some(n) => {
                let back = n.wrapping_sub(seq);
                if back >= WINDOW || self.taken & (1 << back) != 0 {
                    self.duplicates += 1;
                    return None;
                }
                self.taken |= 1 << back;
            }
        }
        let from_copy = h.channel == super::wire::CH_AUDIO_RED;
        if from_copy {
            self.recovered_by_copy += 1;
        }
        Some(AudioPacket {
            packet_seq: seq,
            ts_48khz: h.ts_48khz,
            capture_us: h.capture_us,
            opus: opus.to_vec(),
            from_copy,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webtransport::wire::{CH_AUDIO, CH_AUDIO_RED};

    fn h(channel: u8, packet_seq: u16) -> AudioHeader {
        AudioHeader {
            channel,
            pkt_seq: 0,
            packet_seq,
            ts_48khz: 0,
            capture_us: 0,
        }
    }

    #[test]
    fn a_copy_fills_a_loss_and_a_second_copy_is_dropped() {
        let mut d = AudioDeduper::default();
        assert!(d.accept(&h(CH_AUDIO, 1), b"a").is_some());
        // Packet 2 lost; 3's datagram is preceded by the copy of 2.
        let p = d.accept(&h(CH_AUDIO_RED, 2), b"b").unwrap();
        assert!(p.from_copy);
        assert!(d.accept(&h(CH_AUDIO, 3), b"c").is_some());
        assert!(d.accept(&h(CH_AUDIO_RED, 3), b"c").is_none());
        assert!(
            d.accept(&h(CH_AUDIO, 2), b"b").is_none(),
            "the late original is a duplicate"
        );
        assert_eq!(d.duplicates, 2);
        // Far behind: dropped.
        assert!(d
            .accept(&h(CH_AUDIO, 3u16.wrapping_sub(WINDOW)), b"x")
            .is_none());
        // Wraps.
        assert!(d
            .accept(&h(CH_AUDIO, 3u16.wrapping_add(0x7000)), b"y")
            .is_some());
    }
}
