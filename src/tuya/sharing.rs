//! Pure-Rust implementation of the Tuya Device Sharing QR-code login & device fetch flow.
//!
//! Allows any Smart Life / Tuya Smart / Colorpanda user to pull their device IDs and
//! 16-byte `local_key`s with a simple QR scan—no Tuya `IoT` Developer Portal account needed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes_gcm::{AeadInPlace, Aes128Gcm, KeyInit, Nonce};
use anyhow::{Context, Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use image::Luma;
use qrcode::QrCode;
use rand::Rng;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::protocol::hmac_sha256;

const APIGW_HOST: &str = "https://apigw.iotbing.com";
const CLIENT_ID: &str = "HA_3y9q4ak7g4ephrvke";
const SCHEMA: &str = "haauthorize";
const NONCE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTWXYZabcdefhijkmnprstwxyz2345678";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrSession {
    pub user_code: String,
    pub token: String,
    pub qr_uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudDevice {
    pub id: String,
    pub name: String,
    pub local_key: String,
    pub category: String,
    pub product_name: String,
    pub online: bool,
}

#[derive(Debug, Clone)]
pub struct AuthTokens {
    pub endpoint: String,
    pub access_token: String,
    pub refresh_token: String,
    pub terminal_id: String,
}

pub struct SharingClient {
    http: Client,
}

impl SharingClient {
    pub fn new() -> Result<Self> {
        let http = Client::builder().timeout(Duration::from_secs(12)).build()?;
        Ok(Self { http })
    }

    /// Step 1: Request a QR login token from Tuya's Device Sharing gateway.
    pub async fn start_qr_login(&self, user_code: &str) -> Result<QrSession> {
        let user_code = user_code.trim();
        if user_code.is_empty() {
            return Err(anyhow!("user code cannot be empty"));
        }
        let url = format!(
            "{APIGW_HOST}/v1.0/m/life/home-assistant/qrcode/tokens?clientid={CLIENT_ID}&usercode={user_code}&schema={SCHEMA}"
        );
        let resp: Value = self
            .http
            .post(&url)
            .send()
            .await
            .context("failed to contact Tuya QR gateway")?
            .json()
            .await?;

        if !resp
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let msg = resp
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(anyhow!("Tuya QR request failed: {msg}"));
        }

        let token = resp["result"]["qrcode"]
            .as_str()
            .ok_or_else(|| anyhow!("missing qrcode token in response"))?
            .to_string();
        let qr_uri = format!("tuyaSmart--qrLogin?token={token}");

        Ok(QrSession {
            user_code: user_code.to_string(),
            token,
            qr_uri,
        })
    }

    /// Render a QR code PNG image for display inside the Omarchy widget panel.
    pub fn render_qr_png(qr_uri: &str, out_path: &Path) -> Result<()> {
        let code = QrCode::new(qr_uri.as_bytes()).context("QR encode failed")?;
        let img = code
            .render::<Luma<u8>>()
            .quiet_zone(true)
            .module_dimensions(8, 8)
            .build();
        img.save(out_path)
            .with_context(|| format!("failed to write QR PNG to {}", out_path.display()))?;
        Ok(())
    }

    /// Render a compact UTF-8 block QR code for interactive CLI setup.
    pub fn render_qr_terminal(qr_uri: &str) -> Result<String> {
        let code = QrCode::new(qr_uri.as_bytes()).context("QR encode failed")?;
        let rendered = code
            .render::<qrcode::render::unicode::Dense1x2>()
            .quiet_zone(true)
            .build();
        Ok(rendered)
    }

    /// Step 2: Poll once to check if the user confirmed the QR login in the mobile app.
    pub async fn poll_qr_login(&self, session: &QrSession) -> Result<Option<AuthTokens>> {
        let url = format!(
            "{APIGW_HOST}/v1.0/m/life/home-assistant/qrcode/tokens/{}?clientid={CLIENT_ID}&usercode={}",
            session.token, session.user_code
        );
        let resp: Value = self.http.get(&url).send().await?.json().await?;
        if !resp
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let r = &resp["result"];
        Ok(Some(AuthTokens {
            endpoint: r["endpoint"]
                .as_str()
                .ok_or_else(|| anyhow!("missing endpoint"))?
                .to_string(),
            access_token: r["access_token"]
                .as_str()
                .ok_or_else(|| anyhow!("missing access_token"))?
                .to_string(),
            refresh_token: r["refresh_token"]
                .as_str()
                .ok_or_else(|| anyhow!("missing refresh_token"))?
                .to_string(),
            terminal_id: r["terminal_id"].as_str().unwrap_or("").to_string(),
        }))
    }

    /// Step 3: Fetch all smart devices (including 16-byte `local_key`) across the user's homes.
    pub async fn fetch_devices(&self, tokens: &AuthTokens) -> Result<Vec<CloudDevice>> {
        let homes_val = self
            .signed_get(tokens, "/v1.0/m/life/users/homes", None)
            .await?;
        let homes = homes_val
            .as_array()
            .ok_or_else(|| anyhow!("unexpected homes response"))?;

        let mut devices = Vec::new();
        for home in homes {
            let Some(home_id) = home.get("ownerId").and_then(|v| match v {
                Value::String(id) => Some(id.clone()),
                Value::Number(id) => Some(id.to_string()),
                _ => None,
            }) else {
                continue;
            };
            let mut params = BTreeMap::new();
            params.insert("homeId".to_string(), Value::String(home_id));
            let devs_val = self
                .signed_get(tokens, "/v1.0/m/life/ha/home/devices", Some(&params))
                .await?;
            if let Some(arr) = devs_val.as_array() {
                for d in arr {
                    let id = d["id"].as_str().unwrap_or("").to_string();
                    let local_key = d["local_key"].as_str().unwrap_or("").to_string();
                    if id.is_empty() || local_key.len() != 16 {
                        continue;
                    }
                    devices.push(CloudDevice {
                        id,
                        name: d["name"].as_str().unwrap_or("Tuya Light").to_string(),
                        local_key,
                        category: d["category"].as_str().unwrap_or("").to_string(),
                        product_name: d["product_name"].as_str().unwrap_or("").to_string(),
                        online: d["online"].as_bool().unwrap_or(false),
                    });
                }
            }
        }
        Ok(devices)
    }

    async fn signed_get(
        &self,
        tokens: &AuthTokens,
        path: &str,
        params: Option<&BTreeMap<String, Value>>,
    ) -> Result<Value> {
        let rid = Uuid::new_v4().to_string();
        let hash_key = format!(
            "{:x}",
            md5::compute(format!("{rid}{}", tokens.refresh_token))
        );
        let secret = hex::encode(hmac_sha256(rid.as_bytes(), hash_key.as_bytes()));
        let secret_key = &secret.as_bytes()[..16];

        let mut query_enc = String::new();
        let mut req_url = format!("{}{path}", tokens.endpoint);
        if let Some(map) = params
            && !map.is_empty()
        {
            let compact = serde_json::to_string(map)?;
            query_enc = encrypt_sharing_param(&compact, secret_key)?;
            req_url = format!("{req_url}?encdata={}", urlencoding_simple(&query_enc));
        }

        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
            .to_string();

        let sign_headers = [
            ("X-appKey", CLIENT_ID),
            ("X-requestId", rid.as_str()),
            ("X-time", t.as_str()),
            ("X-token", tokens.access_token.as_str()),
        ];

        let mut header_str = String::new();
        for (k, v) in &sign_headers {
            if !v.is_empty() {
                if !header_str.is_empty() {
                    header_str.push_str("||");
                }
                header_str.push_str(k);
                header_str.push('=');
                header_str.push_str(v);
            }
        }
        if !query_enc.is_empty() {
            header_str.push_str(&query_enc);
        }
        let sign = hex::encode(hmac_sha256(hash_key.as_bytes(), header_str.as_bytes()));

        let mut req = self.http.get(&req_url);
        for (k, v) in &sign_headers {
            req = req.header(*k, *v);
        }
        req = req.header("X-sid", "").header("X-sign", sign);

        let resp: Value = req.send().await?.json().await?;
        if !resp
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let msg = resp
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("API request failed");
            return Err(anyhow!("Tuya cloud error: {msg}"));
        }

        if let Some(enc_result) = resp.get("result").and_then(Value::as_str) {
            let plain = decrypt_sharing_result(enc_result, secret_key)?;
            let parsed: Value = serde_json::from_str(&plain).unwrap_or_else(|_| json!(plain));
            return Ok(parsed);
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }
}

fn encrypt_sharing_param(raw_json: &str, secret_key: &[u8]) -> Result<String> {
    let mut rng = rand::thread_rng();
    let nonce_bytes: [u8; 12] =
        std::array::from_fn(|_| NONCE_ALPHABET[rng.gen_range(0..NONCE_ALPHABET.len())]);
    let cipher =
        Aes128Gcm::new_from_slice(secret_key).map_err(|_| anyhow!("invalid sharing AES key"))?;
    let mut buf = raw_json.as_bytes().to_vec();
    let tag = cipher
        .encrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), b"", &mut buf)
        .map_err(|_| anyhow!("sharing AES-GCM encrypt failed"))?;
    buf.extend_from_slice(tag.as_slice());

    Ok(format!("{}{}", B64.encode(nonce_bytes), B64.encode(&buf)))
}

fn decrypt_sharing_result(b64_cipher: &str, secret_key: &[u8]) -> Result<String> {
    let raw = B64
        .decode(b64_cipher)
        .context("failed to base64-decode Tuya API result")?;
    if raw.len() < 28 {
        return Err(anyhow!("encrypted Tuya result too short"));
    }
    let nonce = &raw[..12];
    let ct_end = raw.len() - 16;
    let tag = &raw[ct_end..];

    let cipher =
        Aes128Gcm::new_from_slice(secret_key).map_err(|_| anyhow!("invalid sharing AES key"))?;
    let mut pt = raw[12..ct_end].to_vec();
    cipher
        .decrypt_in_place_detached(Nonce::from_slice(nonce), b"", &mut pt, tag.into())
        .map_err(|_| anyhow!("sharing AES-GCM decrypt failed"))?;
    String::from_utf8(pt).context("decrypted Tuya result not UTF-8")
}

fn urlencoding_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}
