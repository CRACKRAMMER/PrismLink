use bytes::BytesMut;
use prismlink_protocol::{
    ChannelId, HIGH_FREQ_INPUT_INNER_HEADER_LEN, HighFreqInputInnerHeader, ProtocolError,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    SideBack,
    SideForward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GamepadKind {
    Xbox360,
    DualSense,
    SwitchPro,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GamepadState {
    pub buttons: u32,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
    pub left_trigger: u16,
    pub right_trigger: u16,
    /// Optional 6-axis IMU gyro (millideg/s) and accelerometer (milli-g).
    pub gyro_xyz: Option<[i16; 3]>,
    pub accel_xyz: Option<[i16; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamepadHapticsEvent {
    pub slot: u8,
    pub low_freq_motor: u16,
    pub high_freq_motor: u16,
    pub left_trigger_motor: u16,
    pub right_trigger_motor: u16,
}

/// High-frequency unreliable FPS input records packed right behind the 8-byte `HighFreqInputInnerHeader`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighFreqInputRecord {
    /// Raw relative mouse delta (sub-pixel fixed point 1/16 px or raw counts).
    RelativeMouse { dx: i16, dy: i16 },
    /// High-resolution scroll delta.
    MouseScroll { dx: i16, dy: i16 },
    /// Gamepad analog sticks + triggers for a controller slot.
    GamepadAnalog {
        slot: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    },
    /// 6-axis IMU sample (gyro + accel).
    GamepadImu {
        slot: u8,
        gyro: [i16; 3],
        accel: [i16; 3],
    },
    /// Normalized absolute mouse position (`0..=65535` mapped to `0.0..=1.0`) for desktop office mode.
    AbsoluteMouse {
        norm_x_u16: u16,
        norm_y_u16: u16,
        display_id: u8,
    },
}

impl HighFreqInputRecord {
    pub fn encode_into(&self, dst: &mut [u8]) -> Result<usize, ProtocolError> {
        let needed = match *self {
            Self::RelativeMouse { .. } | Self::MouseScroll { .. } => 5,
            Self::GamepadAnalog { .. } | Self::GamepadImu { .. } => 14,
            Self::AbsoluteMouse { .. } => 6,
        };
        if dst.len() < needed {
            return Err(ProtocolError::InvalidPayload(
                "high-freq input buffer too small".into(),
            ));
        }
        match *self {
            Self::RelativeMouse { dx, dy } => {
                dst[0] = 1;
                dst[1..3].copy_from_slice(&dx.to_be_bytes());
                dst[3..5].copy_from_slice(&dy.to_be_bytes());
            }
            Self::MouseScroll { dx, dy } => {
                dst[0] = 2;
                dst[1..3].copy_from_slice(&dx.to_be_bytes());
                dst[3..5].copy_from_slice(&dy.to_be_bytes());
            }
            Self::GamepadAnalog {
                slot,
                lx,
                ly,
                rx,
                ry,
                lt,
                rt,
            } => {
                dst[0] = 3;
                dst[1] = slot;
                dst[2..4].copy_from_slice(&lx.to_be_bytes());
                dst[4..6].copy_from_slice(&ly.to_be_bytes());
                dst[6..8].copy_from_slice(&rx.to_be_bytes());
                dst[8..10].copy_from_slice(&ry.to_be_bytes());
                dst[10..12].copy_from_slice(&lt.to_be_bytes());
                dst[12..14].copy_from_slice(&rt.to_be_bytes());
            }
            Self::GamepadImu { slot, gyro, accel } => {
                dst[0] = 4;
                dst[1] = slot;
                let mut off = 2;
                for g in gyro {
                    dst[off..off + 2].copy_from_slice(&g.to_be_bytes());
                    off += 2;
                }
                for a in accel {
                    dst[off..off + 2].copy_from_slice(&a.to_be_bytes());
                    off += 2;
                }
            }
            Self::AbsoluteMouse {
                norm_x_u16,
                norm_y_u16,
                display_id,
            } => {
                dst[0] = 5;
                dst[1..3].copy_from_slice(&norm_x_u16.to_be_bytes());
                dst[3..5].copy_from_slice(&norm_y_u16.to_be_bytes());
                dst[5] = display_id;
            }
        }
        Ok(needed)
    }

    pub fn encode(&self, out: &mut BytesMut) {
        let mut tmp = [0u8; 16];
        if let Ok(n) = self.encode_into(&mut tmp) {
            out.extend_from_slice(&tmp[..n]);
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), ProtocolError> {
        if bytes.is_empty() {
            return Err(ProtocolError::Truncated {
                expected: 1,
                actual: 0,
            });
        }
        match bytes[0] {
            1 => {
                if bytes.len() < 5 {
                    return Err(ProtocolError::Truncated {
                        expected: 5,
                        actual: bytes.len(),
                    });
                }
                Ok((
                    Self::RelativeMouse {
                        dx: i16::from_be_bytes([bytes[1], bytes[2]]),
                        dy: i16::from_be_bytes([bytes[3], bytes[4]]),
                    },
                    5,
                ))
            }
            2 => {
                if bytes.len() < 5 {
                    return Err(ProtocolError::Truncated {
                        expected: 5,
                        actual: bytes.len(),
                    });
                }
                Ok((
                    Self::MouseScroll {
                        dx: i16::from_be_bytes([bytes[1], bytes[2]]),
                        dy: i16::from_be_bytes([bytes[3], bytes[4]]),
                    },
                    5,
                ))
            }
            3 => {
                if bytes.len() < 14 {
                    return Err(ProtocolError::Truncated {
                        expected: 14,
                        actual: bytes.len(),
                    });
                }
                Ok((
                    Self::GamepadAnalog {
                        slot: bytes[1],
                        lx: i16::from_be_bytes([bytes[2], bytes[3]]),
                        ly: i16::from_be_bytes([bytes[4], bytes[5]]),
                        rx: i16::from_be_bytes([bytes[6], bytes[7]]),
                        ry: i16::from_be_bytes([bytes[8], bytes[9]]),
                        lt: u16::from_be_bytes([bytes[10], bytes[11]]),
                        rt: u16::from_be_bytes([bytes[12], bytes[13]]),
                    },
                    14,
                ))
            }
            4 => {
                if bytes.len() < 14 {
                    return Err(ProtocolError::Truncated {
                        expected: 14,
                        actual: bytes.len(),
                    });
                }
                Ok((
                    Self::GamepadImu {
                        slot: bytes[1],
                        gyro: [
                            i16::from_be_bytes([bytes[2], bytes[3]]),
                            i16::from_be_bytes([bytes[4], bytes[5]]),
                            i16::from_be_bytes([bytes[6], bytes[7]]),
                        ],
                        accel: [
                            i16::from_be_bytes([bytes[8], bytes[9]]),
                            i16::from_be_bytes([bytes[10], bytes[11]]),
                            i16::from_be_bytes([bytes[12], bytes[13]]),
                        ],
                    },
                    14,
                ))
            }
            5 => {
                if bytes.len() < 6 {
                    return Err(ProtocolError::Truncated {
                        expected: 6,
                        actual: bytes.len(),
                    });
                }
                Ok((
                    Self::AbsoluteMouse {
                        norm_x_u16: u16::from_be_bytes([bytes[1], bytes[2]]),
                        norm_y_u16: u16::from_be_bytes([bytes[3], bytes[4]]),
                        display_id: bytes[5],
                    },
                    6,
                ))
            }
            other => Err(ProtocolError::InvalidPayload(format!(
                "unknown high-freq input record tag {other}"
            ))),
        }
    }
}

/// Encode a batch of high-frequency input records into a caller-provided stack/scratch buffer.
pub fn encode_high_freq_batch_into<'a>(
    input_seq: u16,
    client_ts_us: u32,
    records: &[HighFreqInputRecord],
    out: &'a mut [u8],
) -> Result<&'a [u8], ProtocolError> {
    if records.len() > usize::from(u8::MAX) {
        return Err(ProtocolError::InvalidPayload(
            "high-freq input batch exceeds u8::MAX records".into(),
        ));
    }
    if out.len() < HIGH_FREQ_INPUT_INNER_HEADER_LEN {
        return Err(ProtocolError::InvalidPayload(
            "high-freq input buffer smaller than header".into(),
        ));
    }
    let header = HighFreqInputInnerHeader {
        channel_id: ChannelId::HighFreqInput,
        record_count: records.len() as u8,
        input_seq,
        client_ts_us,
    };
    out[..HIGH_FREQ_INPUT_INNER_HEADER_LEN].copy_from_slice(&header.encode());
    let mut cursor = HIGH_FREQ_INPUT_INNER_HEADER_LEN;
    for rec in records {
        cursor += rec.encode_into(&mut out[cursor..])?;
    }
    Ok(&out[..cursor])
}

/// Encode a batch of high-frequency input records using the lightweight 8-byte inner header.
pub fn encode_high_freq_batch(
    input_seq: u16,
    client_ts_us: u32,
    records: &[HighFreqInputRecord],
) -> Result<Vec<u8>, ProtocolError> {
    if records.len() > usize::from(u8::MAX) {
        return Err(ProtocolError::InvalidPayload(
            "high-freq input batch exceeds u8::MAX records".into(),
        ));
    }
    let mut buf = vec![0u8; HIGH_FREQ_INPUT_INNER_HEADER_LEN + records.len() * 14];
    let used = encode_high_freq_batch_into(input_seq, client_ts_us, records, &mut buf)?.len();
    buf.truncate(used);
    Ok(buf)
}

pub fn decode_high_freq_batch(
    plaintext: &[u8],
) -> Result<(HighFreqInputInnerHeader, Vec<HighFreqInputRecord>), ProtocolError> {
    let header = HighFreqInputInnerHeader::decode(plaintext)?;
    if header.channel_id != ChannelId::HighFreqInput {
        return Err(ProtocolError::InvalidPayload(format!(
            "expected HighFreqInput channel, got {:?}",
            header.channel_id
        )));
    }
    let mut cursor = HIGH_FREQ_INPUT_INNER_HEADER_LEN;
    let mut records = Vec::with_capacity(usize::from(header.record_count));
    for _ in 0..header.record_count {
        let (rec, used) = HighFreqInputRecord::decode(&plaintext[cursor..])?;
        cursor += used;
        records.push(rec);
    }
    Ok((header, records))
}
