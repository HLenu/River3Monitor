//! Type 7 BLE encryption and the sans-I/O authentication exchange.

use std::sync::OnceLock;

use aes::Aes128;
use base64::{engine::general_purpose::STANDARD, Engine};
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use md5::{Digest, Md5};

use crate::{
    frame::{
        build_inner, build_outer, parse_inner, parse_inner_no_xor, Inner, FRAME_TYPE_COMMAND,
        FRAME_TYPE_PROTOCOL,
    },
    secp160r1::KeyPair,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CryptoError {
    #[error("could not generate a random private key")]
    Random,
    #[error("invalid secp160r1 private key")]
    InvalidPrivateKey,
    #[error("invalid secp160r1 peer public key")]
    InvalidPublicKey,
    #[error("secp160r1 multiplication produced the point at infinity")]
    PointAtInfinity,
    #[error("invalid embedded BLE key table")]
    InvalidKeyData,
    #[error("BLE key seed points outside the key table")]
    SeedOutOfBounds,
    #[error("unexpected BLE handshake frame type")]
    UnexpectedFrameType,
    #[error("unsupported BLE ECDH curve")]
    UnsupportedCurve,
    #[error("invalid BLE session key reply")]
    InvalidSessionReply,
    #[error("invalid BLE authentication reply")]
    InvalidAuthReply,
    #[error("device rejected BLE authentication")]
    AuthRejected,
    #[error("BLE handshake has already completed")]
    HandshakeComplete,
}

static KEYDATA: OnceLock<Vec<u8>> = OnceLock::new();

pub fn embedded_keydata() -> Result<&'static [u8], CryptoError> {
    let keydata = KEYDATA.get_or_init(|| {
        let encoded = include_str!("../assets/river3_ble_keydata.b64");
        let encoded: Vec<_> = encoded
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        STANDARD.decode(encoded).unwrap_or_default()
    });
    if keydata.len() == 65_280 {
        Ok(keydata)
    } else {
        Err(CryptoError::InvalidKeyData)
    }
}

pub fn encrypt_aes_cbc(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    let pad = 16 - data.len() % 16;
    let mut buffer = Vec::with_capacity(data.len() + pad);
    buffer.extend_from_slice(data);
    buffer.resize(data.len() + pad, pad as u8);
    let len = buffer.len();
    cbc::Encryptor::<Aes128>::new_from_slices(key, iv)
        .expect("fixed AES-128 key and IV sizes")
        .encrypt_padded_mut::<NoPadding>(&mut buffer, len)
        .expect("complete AES blocks");
    buffer
}

pub fn decrypt_aes_cbc(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    let aligned = data.len() - data.len() % 16;
    if aligned == 0 {
        return Vec::new();
    }
    let mut buffer = data[..aligned].to_vec();
    cbc::Decryptor::<Aes128>::new_from_slices(key, iv)
        .expect("fixed AES-128 key and IV sizes")
        .decrypt_padded_mut::<NoPadding>(&mut buffer)
        .expect("complete AES blocks");
    let pad = usize::from(buffer[aligned - 1]);
    if (1..=16).contains(&pad)
        && buffer[aligned - pad..]
            .iter()
            .all(|&byte| usize::from(byte) == pad)
    {
        buffer.truncate(aligned - pad);
    }
    buffer
}

pub fn derive_session_key(
    keydata: &[u8],
    seed: [u8; 2],
    srand: &[u8; 16],
) -> Result<[u8; 16], CryptoError> {
    let pos = usize::from(seed[0]) * 0x10 + usize::from(seed[1].wrapping_sub(1)) * 0x100;
    let key = keydata
        .get(pos..pos + 16)
        .ok_or(CryptoError::SeedOutOfBounds)?;
    let mut digest = Md5::new();
    digest.update(key);
    digest.update(srand);
    Ok(digest.finalize().into())
}

pub fn auth_payload(user_id: &str, serial: &str) -> [u8; 32] {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut digest = Md5::new();
    digest.update(user_id.as_bytes());
    digest.update(serial.as_bytes());
    let mut payload = [0; 32];
    for (pair, byte) in payload
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(digest.finalize())
    {
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 0x0f)];
    }
    payload
}

pub fn build_time_sync_payload(mut unix_secs: u64) -> Vec<u8> {
    let mut payload = vec![0x08];
    while unix_secs >= 0x80 {
        payload.push(unix_secs as u8 | 0x80);
        unix_secs >>= 7;
    }
    payload.push(unix_secs as u8);
    payload
}

pub struct BleSession {
    key: [u8; 16],
    iv: [u8; 16],
}

impl BleSession {
    pub fn decrypt_telemetry_frame(&self, outer_payload: &[u8]) -> Option<Inner> {
        parse_inner(&decrypt_aes_cbc(outer_payload, &self.key, &self.iv))
    }

    /// Encrypts an inner packet and wraps it for a BLE write.
    pub fn encrypt_inner(&self, inner_bytes: &[u8]) -> Vec<u8> {
        let encrypted = encrypt_aes_cbc(inner_bytes, &self.key, &self.iv);
        build_outer(FRAME_TYPE_PROTOCOL, &encrypted)
    }
}

pub struct OutgoingPacket {
    pub data: Vec<u8>,
    pub write_with_response: bool,
}

pub enum HandshakeAction {
    Send(OutgoingPacket),
    Authenticated {
        session: BleSession,
        time_sync_packet: OutgoingPacket,
    },
}

enum State {
    WaitPubKey(KeyPair),
    WaitSessionKey(BleSession),
    WaitAuthReply(BleSession),
    Complete,
}

pub struct BleHandshake {
    auth: [u8; 32],
    state: State,
}

impl BleHandshake {
    pub fn start(
        user_id: impl AsRef<str>,
        serial: impl AsRef<str>,
    ) -> Result<(Self, OutgoingPacket), CryptoError> {
        Ok(Self::start_with_keypair(
            user_id,
            serial,
            KeyPair::generate()?,
        ))
    }

    pub fn start_with_keypair(
        user_id: impl AsRef<str>,
        serial: impl AsRef<str>,
        keypair: KeyPair,
    ) -> (Self, OutgoingPacket) {
        let mut payload = [0; 42];
        payload[0] = 0x01;
        payload[2..].copy_from_slice(keypair.public_bytes());
        (
            Self {
                auth: auth_payload(user_id.as_ref(), serial.as_ref()),
                state: State::WaitPubKey(keypair),
            },
            OutgoingPacket {
                data: build_outer(FRAME_TYPE_COMMAND, &payload),
                write_with_response: false,
            },
        )
    }

    pub fn on_outer_frame(
        &mut self,
        frame_type: u8,
        payload: &[u8],
        now_unix_secs: u64,
    ) -> Result<HandshakeAction, CryptoError> {
        match &self.state {
            State::WaitPubKey(keypair) => {
                require_frame_type(frame_type, FRAME_TYPE_COMMAND)?;
                let curve = *payload.get(2).ok_or(CryptoError::InvalidPublicKey)?;
                if ecdh_type_size(curve) != 40 {
                    return Err(CryptoError::UnsupportedCurve);
                }
                let public_key = payload.get(3..43).ok_or(CryptoError::InvalidPublicKey)?;
                let secret = keypair.shared_secret(public_key)?;
                let key = secret[..16].try_into().expect("16-byte provisional key");
                let iv = Md5::digest(secret).into();
                self.state = State::WaitSessionKey(BleSession { key, iv });
                Ok(HandshakeAction::Send(OutgoingPacket {
                    data: build_outer(FRAME_TYPE_COMMAND, &[0x02]),
                    write_with_response: false,
                }))
            }
            State::WaitSessionKey(provisional) => {
                require_frame_type(frame_type, FRAME_TYPE_COMMAND)?;
                let ciphertext = payload
                    .strip_prefix(&[0x02])
                    .ok_or(CryptoError::InvalidSessionReply)?;
                let plain = decrypt_aes_cbc(ciphertext, &provisional.key, &provisional.iv);
                let details = plain.get(..18).ok_or(CryptoError::InvalidSessionReply)?;
                let srand = details[..16]
                    .try_into()
                    .expect("16-byte session random value");
                let seed = [details[16], details[17]];
                let key = derive_session_key(embedded_keydata()?, seed, srand)?;
                let session = BleSession {
                    key,
                    iv: provisional.iv,
                };
                let auth = build_inner(0x21, 0x35, 0x35, 0x86, &self.auth, 1, 3);
                let data = session.encrypt_inner(&auth);
                self.state = State::WaitAuthReply(session);
                Ok(HandshakeAction::Send(OutgoingPacket {
                    data,
                    write_with_response: true,
                }))
            }
            State::WaitAuthReply(session) => {
                require_frame_type(frame_type, FRAME_TYPE_PROTOCOL)?;
                let plain = decrypt_aes_cbc(payload, &session.key, &session.iv);
                let inner = parse_inner_no_xor(&plain).ok_or(CryptoError::InvalidAuthReply)?;
                if (inner.src, inner.dst, inner.command) != (0x35, 0x21, (0x35, 0x86)) {
                    return Err(CryptoError::InvalidAuthReply);
                }
                match inner.payload.first() {
                    Some(0) => {}
                    Some(_) => return Err(CryptoError::AuthRejected),
                    None => return Err(CryptoError::InvalidAuthReply),
                }
                let time = build_time_sync_payload(now_unix_secs);
                let data = session.encrypt_inner(&build_inner(0x21, 0x35, 0x01, 0x52, &time, 2, 3));
                let State::WaitAuthReply(session) =
                    std::mem::replace(&mut self.state, State::Complete)
                else {
                    unreachable!("matched the authentication state");
                };
                Ok(HandshakeAction::Authenticated {
                    session,
                    time_sync_packet: OutgoingPacket {
                        data,
                        write_with_response: true,
                    },
                })
            }
            State::Complete => Err(CryptoError::HandshakeComplete),
        }
    }
}

fn require_frame_type(actual: u8, expected: u8) -> Result<(), CryptoError> {
    if actual == expected {
        Ok(())
    } else {
        Err(CryptoError::UnexpectedFrameType)
    }
}

fn ecdh_type_size(curve: u8) -> usize {
    match curve {
        1 => 52,
        2 => 56,
        3 | 4 => 64,
        _ => 40,
    }
}
