//! River3 BLE transport framing, before session encryption/decryption.
//! CRC is integrity checking, not authentication.
pub fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |mut crc, b| {
        crc ^= b;
        for _ in 0..8 { crc = if crc & 0x80 != 0 { (crc << 1) ^ 7 } else { crc << 1 }; }
        crc
    })
}
pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |mut crc, b| {
        crc ^= *b as u16;
        for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xa001 } else { crc >> 1 }; }
        crc
    })
}
fn checked_crc(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && crc16(&bytes[..bytes.len()-2]) == u16::from_le_bytes([bytes[bytes.len()-2], bytes[bytes.len()-1]])
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Inner { pub version: u8, pub seq: u32, pub src: u8, pub dst: u8, pub command: (u8, u8), pub payload: Vec<u8> }
pub fn parse_inner(data: &[u8]) -> Option<Inner> {
    if data.len() < 5 || data[0] != 0xaa || crc8(&data[..4]) != data[4] { return None; }
    let version = data[1];
    let payload_len = u16::from_le_bytes([data[2], data[3]]) as usize;
    let overhead = if version >= 3 { 13 } else { 11 };
    let start = 5 + overhead;
    if data.len() != start + payload_len + 2 || !checked_crc(data) { return None; }
    let seq = u32::from_le_bytes(data[6..10].try_into().ok()?);
    let mut payload = data[start..start+payload_len].to_vec();
    if version == 0x13 { for b in &mut payload { *b ^= seq as u8; } }
    Some(Inner { version, seq, src: data[12], dst: data[13], command: (data[start-2], data[start-1]), payload })
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Frame { Encrypted { frame_type: u8, payload: Vec<u8> }, Inner(Inner) }

/// Handles split magic, partial frames, concatenation, noise and bad CRC.
/// Incomplete frames are bounded by the on-wire u16 length.
#[derive(Default)]
pub struct FrameBuffer { buf: Vec<u8>, pub rejected: u64 }
impl FrameBuffer {
    pub fn clear(&mut self) { self.buf.clear(); }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Frame> {
        let mut frames = Vec::new();
        // Limit temporary buffering even if caller passes a giant chunk.
        for chunk in bytes.chunks(4096) {
            self.buf.extend_from_slice(chunk);
            let mut cursor = 0;
            while cursor < self.buf.len() {
                let data = &self.buf[cursor..];
                if data[0] == 0x5a && data.len() == 1 { break; }
                if data.starts_with(&[0x5a, 0x5a]) {
                    if data.len() < 6 { break; }
                    let len = u16::from_le_bytes([data[4], data[5]]) as usize;
                    if len < 2 { self.rejected += 1; cursor += 1; continue; }
                    let total = 6 + len;
                    if data.len() < total { break; }
                    if checked_crc(&data[..total]) {
                        frames.push(Frame::Encrypted { frame_type: data[2] >> 4, payload: data[6..total-2].to_vec() });
                        cursor += total;
                    } else { self.rejected += 1; cursor += 1; }
                } else if data[0] == 0xaa {
                    if data.len() < 5 { break; }
                    if crc8(&data[..4]) != data[4] { self.rejected += 1; cursor += 1; continue; }
                    let n = u16::from_le_bytes([data[2], data[3]]) as usize;
                    let total = 5 + if data[1] >= 3 { 13 } else { 11 } + n + 2;
                    if data.len() < total { break; }
                    if let Some(inner) = parse_inner(&data[..total]) {
                        frames.push(Frame::Inner(inner)); cursor += total;
                    } else { self.rejected += 1; cursor += 1; }
                } else { cursor += 1; }
            }
            self.buf.drain(..cursor);
        }
        frames
    }
}
