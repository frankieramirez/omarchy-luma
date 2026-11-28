use std::collections::BTreeMap;
use std::time::Duration;

use aes_gcm::{AeadInPlace, Aes128Gcm, KeyInit, Nonce};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout};

use super::protocol::{PREFIX_55AA, PREFIX_6699, aes128_ecb_decrypt};

const UDP_KEY_SEED: &[u8] = b"yGAdlopoPVldABfn";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredDevice {
    pub id: String,
    pub ip: String,
    pub version: String,
    #[serde(default)]
    pub product_key: String,
}

/// Decrypt a Tuya UDP broadcast beacon (ports 6666, 6667, or 7000).
pub fn parse_udp_beacon(packet: &[u8]) -> Option<DiscoveredDevice> {
    if packet.len() < 24 {
        return None;
    }
    let key = md5::compute(UDP_KEY_SEED).0;
    let prefix = u32::from_be_bytes([packet[0], packet[1], packet[2], packet[3]]);

    let json_bytes = match prefix {
        PREFIX_55AA => {
            let len = u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]) as usize;
            if packet.len() < 16 + len || len < 12 {
                return None;
            }
            let payload = &packet[20..16 + len - 8];
            if payload.starts_with(b"{") {
                payload.to_vec()
            } else {
                aes128_ecb_decrypt(&key, payload).ok()?
            }
        }
        PREFIX_6699 => {
            let inner_len =
                u32::from_be_bytes([packet[14], packet[15], packet[16], packet[17]]) as usize;
            let total = 18 + inner_len + 4;
            if packet.len() < total || inner_len < 28 {
                return None;
            }
            let aad = &packet[4..18];
            let iv = &packet[18..30];
            let ct_end = total - 4 - 16;
            let tag = &packet[ct_end..total - 4];
            let cipher = Aes128Gcm::new_from_slice(&key).ok()?;
            let mut pt = packet[30..ct_end].to_vec();
            cipher
                .decrypt_in_place_detached(Nonce::from_slice(iv), aad, &mut pt, tag.into())
                .ok()?;
            if pt.len() >= 4 && !pt.starts_with(b"{") {
                pt[4..].to_vec()
            } else {
                pt
            }
        }
        _ => return None,
    };

    let val: serde_json::Value = serde_json::from_slice(&json_bytes).ok()?;
    let id = val
        .get("gwId")
        .or_else(|| val.get("devId"))
        .and_then(serde_json::Value::as_str)?
        .to_string();
    let ip = val
        .get("ip")
        .and_then(serde_json::Value::as_str)?
        .to_string();
    let version = val
        .get("version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("3.3")
        .to_string();
    let product_key = val
        .get("productKey")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();

    Some(DiscoveredDevice {
        id,
        ip,
        version,
        product_key,
    })
}

/// Listen on Tuya UDP broadcast ports (6666, 6667, 7000) for `duration` and return discovered LAN devices.
pub async fn discover_lan(duration: Duration) -> Vec<DiscoveredDevice> {
    let mut found: BTreeMap<String, DiscoveredDevice> = BTreeMap::new();
    let mut handles = Vec::new();

    for port in [6666u16, 6667u16, 7000u16] {
        handles.push(tokio::spawn(async move {
            let mut local_found = Vec::new();
            let Ok(sock) = UdpSocket::bind(("0.0.0.0", port)).await else {
                return local_found;
            };
            let deadline = Instant::now() + duration;
            let mut buf = [0u8; 2048];
            while Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match timeout(remaining, sock.recv_from(&mut buf)).await {
                    Ok(Ok((n, _addr))) => {
                        if let Some(dev) = parse_udp_beacon(&buf[..n]) {
                            local_found.push(dev);
                        }
                    }
                    _ => break,
                }
            }
            local_found
        }));
    }

    for h in handles {
        if let Ok(devs) = h.await {
            for d in devs {
                found.insert(d.id.clone(), d);
            }
        }
    }

    found.into_values().collect()
}
