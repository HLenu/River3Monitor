//! River3 BLE transport framing, before session encryption/decryption.

pub const SERVICE_UUID: &str = "00000001-0000-1000-8000-00805f9b34fb";
pub const WRITE_UUID: &str = "00000002-0000-1000-8000-00805f9b34fb";
pub const NOTIFY_UUID: &str = "00000003-0000-1000-8000-00805f9b34fb";
pub const FRAME_TYPE_COMMAND: u8 = 0x00;
pub const FRAME_TYPE_PROTOCOL: u8 = 0x01;

fn inner_header_len(version: u8) -> usize {
    if version >= 3 {
        18
    } else {
        16
    }
}

pub fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |mut crc, byte| {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
        crc
    })
}

pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |mut crc, byte| {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xa001
            } else {
                crc >> 1
            };
        }
        crc
    })
}

fn checked_crc(bytes: &[u8]) -> bool {
    let end = bytes.len() - 2;
    crc16(&bytes[..end]) == u16::from_le_bytes([bytes[end], bytes[end + 1]])
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Inner {
    pub version: u8,
    pub seq: u32,
    pub src: u8,
    pub dst: u8,
    pub command: (u8, u8),
    pub payload: Vec<u8>,
}

/// Parses one complete inner frame and decodes the v0x13 payload.
pub fn parse_inner(data: &[u8]) -> Option<Inner> {
    let mut inner = parse_inner_no_xor(data)?;
    if inner.version == 0x13 {
        for byte in &mut inner.payload {
            *byte ^= inner.seq as u8;
        }
    }
    Some(inner)
}

/// Parses an inner frame while leaving its payload bytes unchanged.
pub fn parse_inner_no_xor(data: &[u8]) -> Option<Inner> {
    if data.len() < 5 || data[0] != 0xaa || crc8(&data[..4]) != data[4] {
        return None;
    }
    let version = data[1];
    let payload_len = usize::from(u16::from_le_bytes([data[2], data[3]]));
    let start = inner_header_len(version);
    if data.len() != start + payload_len + 2 || !checked_crc(data) {
        return None;
    }
    Some(Inner {
        version,
        seq: u32::from_le_bytes(data[6..10].try_into().ok()?),
        src: data[12],
        dst: data[13],
        command: (data[start - 2], data[start - 1]),
        payload: data[start..start + payload_len].to_vec(),
    })
}

/// Encodes the supplied payload bytes as-is. Panics if the payload exceeds
/// the 16-bit wire length.
pub fn build_inner(
    src: u8,
    dst: u8,
    cmd_set: u8,
    cmd_id: u8,
    payload: &[u8],
    seq: u32,
    version: u8,
) -> Vec<u8> {
    let length = u16::try_from(payload.len()).expect("inner payload exceeds wire length");
    let mut packet = Vec::with_capacity(inner_header_len(version) + payload.len() + 2);
    packet.extend_from_slice(&[0xaa, version]);
    packet.extend_from_slice(&length.to_le_bytes());
    packet.push(crc8(&packet));
    packet.push(0x0d);
    packet.extend_from_slice(&seq.to_le_bytes());
    packet.extend_from_slice(&[0, 0, src, dst]);
    if version >= 3 {
        packet.extend_from_slice(&[1, 1]);
    }
    packet.extend_from_slice(&[cmd_set, cmd_id]);
    packet.extend_from_slice(payload);
    packet.extend_from_slice(&crc16(&packet).to_le_bytes());
    packet
}

/// Wraps a payload with the outer length and CRC. Panics if the payload
/// plus CRC exceeds the 16-bit wire length.
pub fn build_outer(frame_type: u8, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(payload.len())
        .ok()
        .and_then(|len| len.checked_add(2))
        .expect("outer payload exceeds wire length");
    let mut frame = Vec::with_capacity(6 + usize::from(length));
    frame.extend_from_slice(&[0x5a, 0x5a, (frame_type << 4) & 0xf0, 0x01]);
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&crc16(&frame).to_le_bytes());
    frame
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Frame {
    Encrypted { frame_type: u8, payload: Vec<u8> },
    Inner(Inner),
}

/// Buffers incomplete frames up to the on-wire length limit.
#[derive(Default)]
pub struct FrameBuffer {
    buf: Vec<u8>,
    pub rejected: u64,
}

impl FrameBuffer {
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Frame> {
        let mut frames = Vec::new();
        for chunk in bytes.chunks(4096) {
            self.buf.extend_from_slice(chunk);
            let mut cursor = 0;
            while cursor < self.buf.len() {
                let data = &self.buf[cursor..];
                let (frame, consumed) = if data.starts_with(&[0x5a, 0x5a]) {
                    if data.len() < 6 {
                        break;
                    }
                    let len = usize::from(u16::from_le_bytes([data[4], data[5]]));
                    if len < 2 || data[2] & 0x0f != 0 || data[3] != 1 {
                        self.rejected = self.rejected.saturating_add(1);
                        cursor += 1;
                        continue;
                    }
                    let total = 6 + len;
                    if data.len() < total {
                        break;
                    }
                    let frame = checked_crc(&data[..total]).then(|| Frame::Encrypted {
                        frame_type: data[2] >> 4,
                        payload: data[6..total - 2].to_vec(),
                    });
                    (frame, total)
                } else if data[0] == 0xaa {
                    if data.len() < 5 {
                        break;
                    }
                    if crc8(&data[..4]) != data[4] {
                        self.rejected = self.rejected.saturating_add(1);
                        cursor += 1;
                        continue;
                    }
                    let len = usize::from(u16::from_le_bytes([data[2], data[3]]));
                    let total = inner_header_len(data[1]) + len + 2;
                    if data.len() < total {
                        break;
                    }
                    (parse_inner(&data[..total]).map(Frame::Inner), total)
                } else if data.len() == 1 && data[0] == 0x5a {
                    break;
                } else {
                    cursor += 1;
                    continue;
                };
                if let Some(frame) = frame {
                    frames.push(frame);
                    cursor += consumed;
                } else {
                    self.rejected = self.rejected.saturating_add(1);
                    cursor += 1;
                }
            }
            drop(self.buf.drain(..cursor));
        }
        frames
    }
}
