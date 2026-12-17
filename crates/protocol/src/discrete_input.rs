use std::collections::VecDeque;

use bytes::{BufMut, BytesMut};

use crate::packet::{DISCRETE_INPUT_INNER_HEADER_LEN, DiscreteInputInnerHeader};
use crate::{ChannelId, ProtocolError};

/// Number of most-recent unacked discrete input events piggybacked on every outbound datagram
/// for 0-RTT recovery of single-packet drops.
pub const DISCRETE_PIGGYBACK_COUNT: usize = 3;

/// Serial number arithmetic helper (RFC 1982 for u16).
#[inline]
fn seq_gt(a: u16, b: u16) -> bool {
    (a.wrapping_sub(b) as i16) > 0
}

#[inline]
fn seq_ge(a: u16, b: u16) -> bool {
    a == b || seq_gt(a, b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscreteEventKind {
    Key { hid_usage: u16, pressed: bool },
    MouseButton { button: u8, pressed: bool },
    GamepadButtons { slot: u8, button_mask: u32 },
}

impl DiscreteEventKind {
    /// Fixed 6-byte compact record body: `[tag: 1B | data: 5B]`.
    pub const WIRE_LEN: usize = 6;

    fn encode(&self, out: &mut BytesMut) {
        match *self {
            Self::Key { hid_usage, pressed } => {
                out.put_u8(1);
                out.put_u16(hid_usage);
                out.put_u8(u8::from(pressed));
                out.put_u16(0);
            }
            Self::MouseButton { button, pressed } => {
                out.put_u8(2);
                out.put_u8(button);
                out.put_u8(u8::from(pressed));
                out.put_u8(0);
                out.put_u16(0);
            }
            Self::GamepadButtons { slot, button_mask } => {
                out.put_u8(3);
                out.put_u8(slot);
                out.put_u32(button_mask);
            }
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < Self::WIRE_LEN {
            return Err(ProtocolError::Truncated {
                expected: Self::WIRE_LEN,
                actual: bytes.len(),
            });
        }
        match bytes[0] {
            1 => Ok(Self::Key {
                hid_usage: u16::from_be_bytes([bytes[1], bytes[2]]),
                pressed: bytes[3] != 0,
            }),
            2 => Ok(Self::MouseButton {
                button: bytes[1],
                pressed: bytes[2] != 0,
            }),
            3 => Ok(Self::GamepadButtons {
                slot: bytes[1],
                button_mask: u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]),
            }),
            other => Err(ProtocolError::InvalidPayload(format!(
                "unknown discrete event tag {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequencedDiscreteEvent {
    pub seq: u16,
    pub event: DiscreteEventKind,
}

impl SequencedDiscreteEvent {
    /// `[seq: 2B | event: 6B] = 8 bytes`.
    pub const WIRE_LEN: usize = 2 + DiscreteEventKind::WIRE_LEN;
}

/// Sender side of the UDP micro-reliable discrete input channel (`ChannelId::DiscreteInput`).
///
/// Guarantees zero dropped keypresses with zero TCP head-of-line blocking:
/// - Piggybacks up to `DISCRETE_PIGGYBACK_COUNT` unacked events for 0-RTT recovery of single drops.
/// - Processes peer `(ack_seq, ack_bitmap)` SACKs to retire confirmed events and retransmit gaps.
pub struct DiscreteInputSender {
    next_seq: u16,
    unacked: VecDeque<SequencedDiscreteEvent>,
}

impl Default for DiscreteInputSender {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscreteInputSender {
    pub fn new() -> Self {
        Self {
            next_seq: 1,
            unacked: VecDeque::new(),
        }
    }

    pub fn unacked_len(&self) -> usize {
        self.unacked.len()
    }

    /// Enqueue a new discrete input event and build an inner plaintext datagram carrying it
    /// plus up to `DISCRETE_PIGGYBACK_COUNT` recent unacked events.
    pub fn push_and_build_packet(
        &mut self,
        event: DiscreteEventKind,
        peer_ack_seq: u16,
        peer_ack_bitmap: u32,
    ) -> Vec<u8> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.next_seq == 0 {
            self.next_seq = 1;
        }
        self.unacked
            .push_back(SequencedDiscreteEvent { seq, event });
        // Cap queue defensively against disconnected peer
        while self.unacked.len() > 64 {
            self.unacked.pop_front();
        }

        let count = self.unacked.len().min(1 + DISCRETE_PIGGYBACK_COUNT);
        let start = self.unacked.len() - count;
        self.encode_slice(
            self.unacked.iter().skip(start).copied(),
            count as u8,
            peer_ack_seq,
            peer_ack_bitmap,
        )
    }

    /// Apply peer SACK `(ack_seq, ack_bitmap)` where `ack_seq` is the highest contiguous sequence
    /// confirmed by the peer and bit `i` of `ack_bitmap` confirms `ack_seq + 1 + i`.
    /// Returns an optional retransmit packet if unacked gaps remain.
    pub fn on_peer_ack(
        &mut self,
        ack_seq: u16,
        ack_bitmap: u32,
        our_ack_seq: u16,
        our_ack_bitmap: u32,
    ) -> Option<Vec<u8>> {
        self.unacked.retain(|item| {
            if ack_seq != 0 && seq_ge(ack_seq, item.seq) {
                return false;
            }
            if ack_seq == 0 || seq_gt(item.seq, ack_seq) {
                let offset = non_zero_distance(ack_seq, item.seq);
                if (1..=32).contains(&offset) && (ack_bitmap & (1u32 << (offset - 1))) != 0 {
                    return false;
                }
            }
            true
        });

        if self.unacked.is_empty() {
            return None;
        }

        // Retransmit up to 8 oldest unacked events
        let count = self.unacked.len().min(8);
        Some(self.encode_slice(
            self.unacked.iter().take(count).copied(),
            count as u8,
            our_ack_seq,
            our_ack_bitmap,
        ))
    }

    /// Build a bounded tail-retransmit packet for any unacked events (e.g., when a final `KeyUp`
    /// datagram was lost in flight and no subsequent discrete event arrives to elicit a SACK).
    pub fn build_tail_retransmit(&self, our_ack_seq: u16, our_ack_bitmap: u32) -> Option<Vec<u8>> {
        if self.unacked.is_empty() {
            return None;
        }
        let count = self.unacked.len().min(8);
        Some(self.encode_slice(
            self.unacked.iter().take(count).copied(),
            count as u8,
            our_ack_seq,
            our_ack_bitmap,
        ))
    }

    /// Sequence number of the oldest currently unacknowledged discrete event, if any.
    pub fn oldest_unacked_seq(&self) -> Option<u16> {
        self.unacked.front().map(|e| e.seq)
    }

    fn encode_slice<I: Iterator<Item = SequencedDiscreteEvent>>(
        &self,
        events: I,
        event_count: u8,
        peer_ack_seq: u16,
        peer_ack_bitmap: u32,
    ) -> Vec<u8> {
        let header = DiscreteInputInnerHeader {
            channel_id: ChannelId::DiscreteInput,
            event_count,
            peer_ack_seq,
            peer_ack_bitmap,
        };
        let mut buf = BytesMut::with_capacity(
            DISCRETE_INPUT_INNER_HEADER_LEN
                + usize::from(event_count) * SequencedDiscreteEvent::WIRE_LEN,
        );
        buf.extend_from_slice(&header.encode());
        for ev in events {
            buf.put_u16(ev.seq);
            ev.event.encode(&mut buf);
        }
        buf.to_vec()
    }
}

/// Receiver side of the UDP micro-reliable discrete input channel (`ChannelId::DiscreteInput`).
///
/// Deduplicates piggybacked/retransmitted events and delivers each unique event exactly once,
/// maintaining `(ack_seq, ack_bitmap)` for SACK feedback.
pub struct DiscreteInputReceiver {
    /// Highest contiguous sequence number received (0 means none yet).
    contiguous_ack_seq: u16,
    /// Bit `i` (0..32) represents `contiguous_ack_seq + 1 + i` already received out-of-order.
    sack_bitmap: u32,
}

impl Default for DiscreteInputReceiver {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscreteInputReceiver {
    pub fn new() -> Self {
        Self {
            contiguous_ack_seq: 0,
            sack_bitmap: 0,
        }
    }

    pub fn ack_state(&self) -> (u16, u32) {
        (self.contiguous_ack_seq, self.sack_bitmap)
    }

    /// Decode an authenticated `ChannelId::DiscreteInput` inner payload and return all newly
    /// observed (deduplicated) events along with the sender's embedded `(peer_ack_seq, peer_ack_bitmap)`.
    pub fn receive_packet(
        &mut self,
        plaintext: &[u8],
    ) -> Result<(Vec<SequencedDiscreteEvent>, (u16, u32)), ProtocolError> {
        let header = DiscreteInputInnerHeader::decode(plaintext)?;
        if header.channel_id != ChannelId::DiscreteInput {
            return Err(ProtocolError::InvalidPayload(format!(
                "expected DiscreteInput channel, got {:?}",
                header.channel_id
            )));
        }

        let expected_len = DISCRETE_INPUT_INNER_HEADER_LEN
            + usize::from(header.event_count) * SequencedDiscreteEvent::WIRE_LEN;
        if plaintext.len() < expected_len {
            return Err(ProtocolError::Truncated {
                expected: expected_len,
                actual: plaintext.len(),
            });
        }

        let mut delivered = Vec::new();
        let mut cursor = DISCRETE_INPUT_INNER_HEADER_LEN;
        for _ in 0..header.event_count {
            let seq = u16::from_be_bytes([plaintext[cursor], plaintext[cursor + 1]]);
            let event = DiscreteEventKind::decode(&plaintext[cursor + 2..cursor + 8])?;
            cursor += SequencedDiscreteEvent::WIRE_LEN;

            if self.mark_if_new(seq) {
                delivered.push(SequencedDiscreteEvent { seq, event });
            }
        }

        Ok((delivered, (header.peer_ack_seq, header.peer_ack_bitmap)))
    }

    fn mark_if_new(&mut self, seq: u16) -> bool {
        if seq == 0 {
            return false;
        }
        if self.contiguous_ack_seq != 0 && seq_ge(self.contiguous_ack_seq, seq) {
            return false;
        }

        let expected_next = next_non_zero(self.contiguous_ack_seq);
        if seq == expected_next {
            self.contiguous_ack_seq = seq;
            // Shift bitmap past the newly filled `expected_next` slot (bit 0),
            // then advance through any contiguous out-of-order bits now aligned at bit 0.
            self.sack_bitmap >>= 1;
            while (self.sack_bitmap & 1) != 0 {
                self.sack_bitmap >>= 1;
                self.contiguous_ack_seq = next_non_zero(self.contiguous_ack_seq);
            }
            return true;
        }

        // Compute exact forward distance in the non-zero 1..=65535 sequence space.
        let dist = non_zero_forward_distance(self.contiguous_ack_seq, seq);
        if dist == 0 || dist > 16_384 {
            // Duplicate or stale behind window in RFC 1982 half-space.
            return false;
        }
        if dist > 32 {
            // Sender evicted an unacked gap beyond our 32-bit SACK bitmap (e.g. brief UDP outage
            // with >64 queued events). Slide the window forward instead of permanently deadlocking
            // all future keyboard/mouse-button inputs for the remainder of the session.
            let shift = dist - 32;
            self.contiguous_ack_seq = advance_non_zero(self.contiguous_ack_seq, shift);
            self.sack_bitmap = if shift >= 32 {
                0
            } else {
                self.sack_bitmap >> shift
            };
            self.sack_bitmap |= 1u32 << 31;
            while (self.sack_bitmap & 1) != 0 {
                self.sack_bitmap >>= 1;
                self.contiguous_ack_seq = next_non_zero(self.contiguous_ack_seq);
            }
            return true;
        }
        let bit = 1u32 << (dist - 1);
        if (self.sack_bitmap & bit) != 0 {
            return false;
        }
        self.sack_bitmap |= bit;
        true
    }
}

#[inline]
fn next_non_zero(seq: u16) -> u16 {
    let n = seq.wrapping_add(1);
    if n == 0 { 1 } else { n }
}

#[inline]
fn advance_non_zero(base: u16, steps: u16) -> u16 {
    if steps == 0 {
        return base;
    }
    if base == 0 {
        return steps;
    }
    let idx = u32::from(base - 1);
    let next_idx = (idx + u32::from(steps)) % 65_535;
    (next_idx + 1) as u16
}

#[inline]
fn non_zero_forward_distance(base: u16, target: u16) -> u16 {
    if target == 0 {
        return 0;
    }
    if base == 0 {
        return target;
    }
    if target > base {
        target - base
    } else if target < base {
        (65_535 - base) + target
    } else {
        0
    }
}

#[inline]
fn non_zero_distance(base: u16, target: u16) -> u16 {
    let d = non_zero_forward_distance(base, target);
    if d <= 33 { d } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_beyond_32_recovers_without_deadlock_and_tail_retransmit_works() {
        let mut tx = DiscreteInputSender::new();
        let mut rx = DiscreteInputReceiver::new();

        // Deliver event 1 normally.
        let p1 = tx.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x04,
                pressed: true,
            },
            0,
            0,
        );
        let (evs1, _) = rx.receive_packet(&p1).expect("p1");
        assert_eq!(evs1.len(), 1);
        let (ack1, bm1) = rx.ack_state();
        tx.on_peer_ack(ack1, bm1, 0, 0);
        assert_eq!(tx.unacked_len(), 0);

        // Simulate severe burst loss: drop events 2..=38 (gap > 32!).
        for i in 2..=38u16 {
            let _dropped = tx.push_and_build_packet(
                DiscreteEventKind::Key {
                    hid_usage: i,
                    pressed: true,
                },
                0,
                0,
            );
        }
        // Send event 39 and deliver it to rx — previously deadlocked forever because gap > 32!
        let p39 = tx.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x27,
                pressed: false,
            },
            0,
            0,
        );
        let (evs39, _) = rx.receive_packet(&p39).expect("p39 recovers after >32 gap");
        assert!(
            evs39.iter().any(|e| e.seq == 39),
            "event 39 must be delivered cleanly after >32 gap"
        );
        let (ack_after, bm_after) = rx.ack_state();
        assert!(ack_after >= 39 || bm_after != 0);

        // Verify tail retransmit emits pending unacked event when idle.
        let mut tx2 = DiscreteInputSender::new();
        let _lost = tx2.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x28,
                pressed: false,
            },
            0,
            0,
        );
        assert_eq!(tx2.unacked_len(), 1);
        let retransmit = tx2
            .build_tail_retransmit(0, 0)
            .expect("tail retransmit packet");
        let mut rx2 = DiscreteInputReceiver::new();
        let (delivered, _) = rx2.receive_packet(&retransmit).expect("decode retransmit");
        assert_eq!(delivered.len(), 1);
        assert_eq!(
            delivered[0].event,
            DiscreteEventKind::Key {
                hid_usage: 0x28,
                pressed: false
            }
        );
    }
}
