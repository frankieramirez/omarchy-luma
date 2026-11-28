use aes::Aes128;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyInit, block_padding::Pkcs7};
use aes_gcm::{AeadInPlace, Aes128Gcm, Nonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use thiserror::Error;

use super::TuyaVersion;

type Aes128EcbEnc = ecb::Encryptor<Aes128>;
type Aes128EcbDec = ecb::Decryptor<Aes128>;
type HmacSha256 = Hmac<Sha256>;

pub const PREFIX_55AA: u32 = 0x0000_55AA;
pub const SUFFIX_AA55: u32 = 0x0000_AA55;
pub const PREFIX_6699: u32 = 0x0000_6699;
pub const SUFFIX_9966: u32 = 0x0000_9966;

pub const CMD_SESS_KEY_NEG_START: u32 = 0x03;
pub const CMD_SESS_KEY_NEG_RESP: u32 = 0x04;
pub const CMD_SESS_KEY_NEG_FINISH: u32 = 0x05;
pub const CMD_CONTROL: u32 = 0x07;
pub const CMD_HEART_BEAT: u32 = 0x09;
pub const CMD_DP_QUERY: u32 = 0x0A;
pub const CMD_CONTROL_NEW: u32 = 0x0D;
pub const CMD_DP_QUERY_NEW: u32 = 0x10;

pub const V33_HEADER: &[u8; 15] = b"3.3\0\0\0\0\0\0\0\0\0\0\0\0";
pub const V34_HEADER: &[u8; 15] = b"3.4\0\0\0\0\0\0\0\0\0\0\0\0";
pub const V35_HEADER: &[u8; 15] = b"3.5\0\0\0\0\0\0\0\0\0\0\0\0";

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid key length: expected 16 bytes, got {0}")]
    InvalidKeyLength(usize),
    #[error("malformed frame: {0}")]
    MalformedFrame(String),
    #[error("checksum or authentication tag mismatch")]
    AuthMismatch,
    #[error("decryption failed")]
    DecryptFailed,
}

#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub seqno: u32,
    pub cmd: u32,
    pub retcode: u32,
    pub payload: Vec<u8>,
}

pub fn aes128_ecb_encrypt(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    if key.len() != 16 {
        return Err(ProtocolError::InvalidKeyLength(key.len()));
    }
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let ct = Aes128EcbEnc::new_from_slice(key)
        .map_err(|_| ProtocolError::InvalidKeyLength(key.len()))?
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
        .map_err(|_| ProtocolError::MalformedFrame("pkcs7 encrypt failed".into()))?;
    Ok(ct.to_vec())
}

pub fn aes128_ecb_decrypt(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    if key.len() != 16 {
        return Err(ProtocolError::InvalidKeyLength(key.len()));
    }
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(ProtocolError::DecryptFailed);
    }
    let mut buf = ciphertext.to_vec();
    let pt = Aes128EcbDec::new_from_slice(key)
        .map_err(|_| ProtocolError::InvalidKeyLength(key.len()))?
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| ProtocolError::DecryptFailed)?;
    Ok(pt.to_vec())
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

/// Derive the 16-byte session key for Tuya v3.4 / v3.5 from local nonce, remote nonce, and `local_key`.
pub fn derive_session_key(
    version: TuyaVersion,
    local_nonce: &[u8; 16],
    remote_nonce: &[u8; 16],
    local_key: &[u8],
) -> Result<[u8; 16], ProtocolError> {
    if local_key.len() != 16 {
        return Err(ProtocolError::InvalidKeyLength(local_key.len()));
    }
    let mut xored = [0u8; 16];
    for i in 0..16 {
        xored[i] = local_nonce[i] ^ remote_nonce[i];
    }

    match version {
        TuyaVersion::V34 => {
            // v3.4 uses single-block AES-128-ECB (no padding -> take first 16 bytes of PKCS7 encryption)
            let enc = aes128_ecb_encrypt(local_key, &xored)?;
            let mut key = [0u8; 16];
            key.copy_from_slice(&enc[..16]);
            Ok(key)
        }
        TuyaVersion::V35 => {
            // v3.5 encrypts XOR(local_nonce, remote_nonce) with AES-128-GCM using IV = local_nonce[0..12]
            let cipher = Aes128Gcm::new_from_slice(local_key)
                .map_err(|_| ProtocolError::InvalidKeyLength(local_key.len()))?;
            let nonce = Nonce::from_slice(&local_nonce[..12]);
            let mut buf = xored.to_vec();
            let _tag = cipher
                .encrypt_in_place_detached(nonce, b"", &mut buf)
                .map_err(|_| ProtocolError::DecryptFailed)?;
            let mut key = [0u8; 16];
            key.copy_from_slice(&buf[..16]);
            Ok(key)
        }
        TuyaVersion::V33 => {
            let mut key = [0u8; 16];
            key.copy_from_slice(local_key);
            Ok(key)
        }
    }
}

/// Encode a Tuya v3.3 packet (`0x55AA` header, AES-128-ECB encrypted payload, CRC32 footer).
pub fn encode_v33(
    seqno: u32,
    cmd: u32,
    payload: &[u8],
    key: &[u8],
    include_header: bool,
) -> Result<Vec<u8>, ProtocolError> {
    let encrypted = if payload.is_empty() {
        Vec::new()
    } else {
        aes128_ecb_encrypt(key, payload)?
    };

    let mut body = Vec::with_capacity(15 + encrypted.len());
    if include_header {
        body.extend_from_slice(V33_HEADER);
    }
    body.extend_from_slice(&encrypted);

    let total_len = (body.len() + 8) as u32;
    let mut frame = Vec::with_capacity(16 + body.len() + 8);
    frame.extend_from_slice(&PREFIX_55AA.to_be_bytes());
    frame.extend_from_slice(&seqno.to_be_bytes());
    frame.extend_from_slice(&cmd.to_be_bytes());
    frame.extend_from_slice(&total_len.to_be_bytes());
    frame.extend_from_slice(&body);

    let crc = crc32fast::hash(&frame);
    frame.extend_from_slice(&crc.to_be_bytes());
    frame.extend_from_slice(&SUFFIX_AA55.to_be_bytes());
    Ok(frame)
}

/// Encode a Tuya v3.4 packet (`0x55AA` header, AES-128-ECB payload, 32-byte HMAC-SHA256 footer).
pub fn encode_v34(
    seqno: u32,
    cmd: u32,
    payload: &[u8],
    session_key: &[u8],
    include_header: bool,
) -> Result<Vec<u8>, ProtocolError> {
    let mut raw = Vec::with_capacity(15 + payload.len());
    if include_header {
        raw.extend_from_slice(V34_HEADER);
    }
    raw.extend_from_slice(payload);

    let encrypted = if raw.is_empty() {
        Vec::new()
    } else {
        aes128_ecb_encrypt(session_key, &raw)?
    };

    let total_len = (encrypted.len() + 36) as u32;
    let mut frame = Vec::with_capacity(16 + encrypted.len() + 36);
    frame.extend_from_slice(&PREFIX_55AA.to_be_bytes());
    frame.extend_from_slice(&seqno.to_be_bytes());
    frame.extend_from_slice(&cmd.to_be_bytes());
    frame.extend_from_slice(&total_len.to_be_bytes());
    frame.extend_from_slice(&encrypted);

    let mac = hmac_sha256(session_key, &frame);
    frame.extend_from_slice(&mac);
    frame.extend_from_slice(&SUFFIX_AA55.to_be_bytes());
    Ok(frame)
}

/// Encode a Tuya v3.5 packet (`0x6699` framing, AES-128-GCM with 12-byte IV + 16-byte tag).
pub fn encode_v35(
    seqno: u32,
    cmd: u32,
    payload: &[u8],
    session_key: &[u8],
    iv: &[u8; 12],
    include_header: bool,
) -> Result<Vec<u8>, ProtocolError> {
    if session_key.len() != 16 {
        return Err(ProtocolError::InvalidKeyLength(session_key.len()));
    }

    let mut plain = Vec::with_capacity(15 + payload.len());
    if include_header {
        plain.extend_from_slice(V35_HEADER);
    }
    plain.extend_from_slice(payload);

    // 6699 header: prefix(4) + unknown(2) + seqno(4) + cmd(4) + payload_len(4)
    // AAD is bytes [4..18] (everything after prefix up to IV)
    let inner_len = (12 + plain.len() + 16) as u32;
    let mut header = Vec::with_capacity(18);
    header.extend_from_slice(&PREFIX_6699.to_be_bytes());
    header.extend_from_slice(&0u16.to_be_bytes());
    header.extend_from_slice(&seqno.to_be_bytes());
    header.extend_from_slice(&cmd.to_be_bytes());
    header.extend_from_slice(&inner_len.to_be_bytes());

    let aad = &header[4..18];
    let cipher = Aes128Gcm::new_from_slice(session_key)
        .map_err(|_| ProtocolError::InvalidKeyLength(session_key.len()))?;
    let nonce = Nonce::from_slice(iv);
    let tag = cipher
        .encrypt_in_place_detached(nonce, aad, &mut plain)
        .map_err(|_| ProtocolError::DecryptFailed)?;

    let mut frame = Vec::with_capacity(header.len() + 12 + plain.len() + 16 + 4);
    frame.extend_from_slice(&header);
    frame.extend_from_slice(iv);
    frame.extend_from_slice(&plain);
    frame.extend_from_slice(tag.as_slice());
    frame.extend_from_slice(&SUFFIX_9966.to_be_bytes());
    Ok(frame)
}

/// Try to extract and decode the first complete Tuya frame from `buf`, advancing `buf` on success.
pub fn decode_next_frame(
    buf: &mut Vec<u8>,
    version: TuyaVersion,
    key: &[u8],
) -> Result<Option<DecodedFrame>, ProtocolError> {
    if buf.len() < 16 {
        return Ok(None);
    }

    let prefix = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    match prefix {
        PREFIX_55AA => decode_55aa(buf, version, key),
        PREFIX_6699 => decode_6699(buf, key),
        _ => {
            // Resync to next valid prefix if stream had noise
            if let Some(pos) = find_prefix(&buf[1..]) {
                buf.drain(..=pos);
                return Ok(None);
            }
            buf.clear();
            Err(ProtocolError::MalformedFrame(format!(
                "unexpected prefix 0x{prefix:08x}"
            )))
        }
    }
}

fn find_prefix(slice: &[u8]) -> Option<usize> {
    slice.windows(4).position(|w| {
        let v = u32::from_be_bytes([w[0], w[1], w[2], w[3]]);
        v == PREFIX_55AA || v == PREFIX_6699
    })
}

fn decode_55aa(
    buf: &mut Vec<u8>,
    version: TuyaVersion,
    key: &[u8],
) -> Result<Option<DecodedFrame>, ProtocolError> {
    let seqno = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let cmd = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let len = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let total = 16 + len;
    if total > 65_536 {
        buf.clear();
        return Err(ProtocolError::MalformedFrame("frame too large".into()));
    }
    if buf.len() < total {
        return Ok(None);
    }

    let frame: Vec<u8> = buf.drain(..total).collect();
    let suffix = u32::from_be_bytes([
        frame[total - 4],
        frame[total - 3],
        frame[total - 2],
        frame[total - 1],
    ]);
    if suffix != SUFFIX_AA55 {
        return Err(ProtocolError::MalformedFrame("bad 55AA suffix".into()));
    }

    let is_v34 = version == TuyaVersion::V34;
    let footer_len = if is_v34 { 36 } else { 8 };
    if len < footer_len + 4 {
        return Err(ProtocolError::MalformedFrame("truncated 55AA frame".into()));
    }

    if is_v34 {
        let expected = &frame[total - 36..total - 4];
        let actual = hmac_sha256(key, &frame[..total - 36]);
        if actual.as_slice() != expected {
            return Err(ProtocolError::AuthMismatch);
        }
    } else {
        let expected = u32::from_be_bytes([
            frame[total - 8],
            frame[total - 7],
            frame[total - 6],
            frame[total - 5],
        ]);
        let actual = crc32fast::hash(&frame[..total - 8]);
        if actual != expected {
            return Err(ProtocolError::AuthMismatch);
        }
    }

    let retcode = u32::from_be_bytes([frame[16], frame[17], frame[18], frame[19]]);
    let mut raw_payload = &frame[20..total - footer_len];

    if raw_payload.is_empty() {
        return Ok(Some(DecodedFrame {
            seqno,
            cmd,
            retcode,
            payload: Vec::new(),
        }));
    }

    // Strip optional plaintext 15-byte version header (e.g. "3.3\0...") before ECB decrypt in v3.3
    if !is_v34 && raw_payload.len() >= 15 && raw_payload.starts_with(b"3.3") {
        raw_payload = &raw_payload[15..];
    }

    let mut decrypted = if raw_payload.len().is_multiple_of(16) {
        aes128_ecb_decrypt(key, raw_payload).unwrap_or_else(|_| raw_payload.to_vec())
    } else {
        raw_payload.to_vec()
    };

    // v3.4 places the 15-byte "3.4\0..." header INSIDE the ciphertext
    if is_v34 && decrypted.len() >= 15 && decrypted.starts_with(b"3.4") {
        decrypted.drain(..15);
    }

    Ok(Some(DecodedFrame {
        seqno,
        cmd,
        retcode,
        payload: decrypted,
    }))
}

fn decode_6699(buf: &mut Vec<u8>, key: &[u8]) -> Result<Option<DecodedFrame>, ProtocolError> {
    if buf.len() < 18 {
        return Ok(None);
    }
    let seqno = u32::from_be_bytes([buf[6], buf[7], buf[8], buf[9]]);
    let cmd = u32::from_be_bytes([buf[10], buf[11], buf[12], buf[13]]);
    let inner_len = u32::from_be_bytes([buf[14], buf[15], buf[16], buf[17]]) as usize;
    let total = 18 + inner_len + 4;
    if total > 65_536 {
        buf.clear();
        return Err(ProtocolError::MalformedFrame("6699 frame too large".into()));
    }
    if buf.len() < total {
        return Ok(None);
    }

    let frame: Vec<u8> = buf.drain(..total).collect();
    let suffix = u32::from_be_bytes([
        frame[total - 4],
        frame[total - 3],
        frame[total - 2],
        frame[total - 1],
    ]);
    if suffix != SUFFIX_9966 {
        return Err(ProtocolError::MalformedFrame("bad 6699 suffix".into()));
    }
    if inner_len < 12 + 16 {
        return Err(ProtocolError::MalformedFrame("truncated 6699 frame".into()));
    }

    let aad = &frame[4..18];
    let iv = &frame[18..30];
    let ct_end = total - 4 - 16;
    let tag = &frame[ct_end..total - 4];

    let cipher =
        Aes128Gcm::new_from_slice(key).map_err(|_| ProtocolError::InvalidKeyLength(key.len()))?;
    let mut plaintext = frame[30..ct_end].to_vec();
    cipher
        .decrypt_in_place_detached(Nonce::from_slice(iv), aad, &mut plaintext, tag.into())
        .map_err(|_| ProtocolError::AuthMismatch)?;

    let (retcode, mut payload) = if plaintext.len() >= 4 {
        let rc = u32::from_be_bytes([plaintext[0], plaintext[1], plaintext[2], plaintext[3]]);
        (rc, plaintext[4..].to_vec())
    } else {
        (0, plaintext)
    };

    if payload.len() >= 15 && payload.starts_with(b"3.5") {
        payload.drain(..15);
    }

    Ok(Some(DecodedFrame {
        seqno,
        cmd,
        retcode,
        payload,
    }))
}
