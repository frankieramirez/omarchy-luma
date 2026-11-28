use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use rand::RngCore;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tracing::debug;

use super::protocol::{
    CMD_CONTROL, CMD_CONTROL_NEW, CMD_DP_QUERY, CMD_DP_QUERY_NEW, CMD_SESS_KEY_NEG_FINISH,
    CMD_SESS_KEY_NEG_RESP, CMD_SESS_KEY_NEG_START, DecodedFrame, decode_next_frame,
    derive_session_key, encode_v33, encode_v34, encode_v35, hmac_sha256,
};
use super::{DpsMap, TuyaVersion};

const TUYA_PORT: u16 = 6668;
const IO_TIMEOUT: Duration = Duration::from_secs(3);

/// Persistent async TCP client for a single Tuya LAN device (v3.3, v3.4, v3.5).
pub struct TuyaClient {
    device_id: String,
    ip: String,
    local_key: [u8; 16],
    session_key: [u8; 16],
    version: TuyaVersion,
    stream: Option<TcpStream>,
    read_buf: Vec<u8>,
    seqno: u32,
    stream_replies_pending: bool,
}

impl TuyaClient {
    pub fn new(
        device_id: impl Into<String>,
        ip: impl Into<String>,
        local_key: &str,
        version: TuyaVersion,
    ) -> Result<Self> {
        let kb = local_key.as_bytes();
        if kb.len() != 16 {
            return Err(anyhow!(
                "Tuya local_key must be exactly 16 bytes, got {}",
                kb.len()
            ));
        }
        let mut key = [0u8; 16];
        key.copy_from_slice(kb);
        Ok(Self {
            device_id: device_id.into(),
            ip: ip.into(),
            local_key: key,
            session_key: key,
            version,
            stream: None,
            read_buf: Vec::with_capacity(4096),
            seqno: 1,
            stream_replies_pending: false,
        })
    }

    pub const fn version(&self) -> TuyaVersion {
        self.version
    }

    pub fn is_connected(&self) -> bool {
        self.stream.is_some()
    }

    pub fn disconnect(&mut self) {
        self.stream = None;
        self.read_buf.clear();
        self.stream_replies_pending = false;
        self.session_key = self.local_key;
    }

    pub async fn connect(&mut self) -> Result<()> {
        self.disconnect();
        let addr = format!("{}:{TUYA_PORT}", self.ip);
        let stream = timeout(IO_TIMEOUT, TcpStream::connect(&addr))
            .await
            .with_context(|| format!("timed out connecting to {addr}"))?
            .with_context(|| format!("failed to connect to {addr}"))?;
        let _ = stream.set_nodelay(true);
        self.stream = Some(stream);
        self.session_key = self.local_key;

        if matches!(self.version, TuyaVersion::V34 | TuyaVersion::V35) {
            self.negotiate_session_key().await?;
        }
        Ok(())
    }

    async fn negotiate_session_key(&mut self) -> Result<()> {
        let mut local_nonce = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut local_nonce);

        self.write_raw_frame(CMD_SESS_KEY_NEG_START, &local_nonce, false)
            .await?;

        let resp = self.read_frame_matching(CMD_SESS_KEY_NEG_RESP).await?;
        if resp.payload.len() < 48 {
            return Err(anyhow!(
                "short session key negotiation response ({} bytes)",
                resp.payload.len()
            ));
        }

        let mut remote_nonce = [0u8; 16];
        remote_nonce.copy_from_slice(&resp.payload[..16]);
        let remote_hmac = &resp.payload[16..48];
        let expected_hmac = hmac_sha256(&self.local_key, &local_nonce);
        if remote_hmac != expected_hmac {
            return Err(anyhow!("remote session key HMAC mismatch"));
        }

        let finish_hmac = hmac_sha256(&self.local_key, &remote_nonce);
        self.write_raw_frame(CMD_SESS_KEY_NEG_FINISH, &finish_hmac, false)
            .await?;

        self.session_key =
            derive_session_key(self.version, &local_nonce, &remote_nonce, &self.local_key)?;
        debug!(
            version = self.version.as_str(),
            "Tuya session key negotiated"
        );
        Ok(())
    }

    fn next_seqno(&mut self) -> u32 {
        let s = self.seqno;
        self.seqno = self.seqno.wrapping_add(1).max(1);
        s
    }

    async fn write_raw_frame(
        &mut self,
        cmd: u32,
        payload: &[u8],
        include_header: bool,
    ) -> Result<()> {
        let seqno = self.next_seqno();
        let frame = match self.version {
            TuyaVersion::V33 => encode_v33(seqno, cmd, payload, &self.session_key, include_header)?,
            TuyaVersion::V34 => encode_v34(seqno, cmd, payload, &self.session_key, include_header)?,
            TuyaVersion::V35 => {
                let mut iv = [0u8; 12];
                rand::thread_rng().fill_bytes(&mut iv);
                encode_v35(seqno, cmd, payload, &self.session_key, &iv, include_header)?
            }
        };

        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| anyhow!("not connected"))?;
        timeout(IO_TIMEOUT, stream.write_all(&frame))
            .await
            .context("write timeout")?
            .context("socket write failed")?;
        Ok(())
    }

    async fn read_next_frame(&mut self) -> Result<DecodedFrame> {
        let mut tmp = [0u8; 2048];
        loop {
            if let Some(frame) =
                decode_next_frame(&mut self.read_buf, self.version, &self.session_key)?
            {
                return Ok(frame);
            }
            let stream = self
                .stream
                .as_mut()
                .ok_or_else(|| anyhow!("not connected"))?;
            let n = timeout(IO_TIMEOUT, stream.read(&mut tmp))
                .await
                .context("read timeout")?
                .context("socket read failed")?;
            if n == 0 {
                self.disconnect();
                return Err(anyhow!("peer closed connection"));
            }
            self.read_buf.extend_from_slice(&tmp[..n]);
        }
    }

    async fn read_frame_matching(&mut self, expected_cmd: u32) -> Result<DecodedFrame> {
        for _ in 0..8 {
            let f = self.read_next_frame().await?;
            let status = matches!(expected_cmd, CMD_DP_QUERY | CMD_DP_QUERY_NEW);
            if (f.cmd == expected_cmd || (status && f.cmd == 8)) && !f.payload.is_empty() {
                return Ok(f);
            }
        }
        Err(anyhow!("did not receive expected cmd 0x{expected_cmd:02x}"))
    }

    /// Query current DPS map from the device.
    pub async fn status(&mut self) -> Result<DpsMap> {
        if !self.is_connected() {
            self.connect().await?;
        } else if self.stream_replies_pending {
            self.drain_stream_replies()?;
        }
        let now = unix_secs();
        let (cmd, payload) = match self.version {
            TuyaVersion::V33 => (
                CMD_DP_QUERY,
                json!({
                    "gwId": self.device_id,
                    "devId": self.device_id,
                    "uid": self.device_id,
                    "t": now.to_string(),
                }),
            ),
            TuyaVersion::V34 | TuyaVersion::V35 => (CMD_DP_QUERY_NEW, json!({})),
        };
        let bytes = serde_json::to_vec(&payload)?;
        self.write_raw_frame(cmd, &bytes, false).await?;

        let frame = self.read_frame_matching(cmd).await?;
        anyhow::ensure!(
            frame.retcode == 0,
            "device rejected status ({})",
            frame.retcode
        );
        status_dps(&frame.payload)
    }

    // Animated effects can run for hours. Consume replies without waiting, so
    // a lamp that acknowledges every color does not fill its TCP send buffer.
    fn drain_stream_replies(&mut self) -> Result<()> {
        let stream = self.stream.as_ref().context("not connected")?;
        let mut buf = [0; 4096];
        for _ in 0..4 {
            match stream.try_read(&mut buf) {
                Ok(0) => anyhow::bail!("peer closed connection"),
                Ok(n) => self.read_buf.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
            while decode_next_frame(&mut self.read_buf, self.version, &self.session_key)?.is_some()
            {
            }
        }
        Ok(())
    }

    /// Send one or more DP updates. If `nowait` is true, fires without awaiting reply for low-latency streaming.
    pub async fn set_dps(&mut self, dps: &DpsMap, nowait: bool) -> Result<()> {
        // A 3.5 lamp uses its own counter. Start a clean session before
        // requesting an acknowledgement after fire-and-forget animation.
        if !self.is_connected()
            || (!nowait && self.version == TuyaVersion::V35 && self.stream_replies_pending)
        {
            self.connect().await?;
        } else if self.stream_replies_pending {
            self.drain_stream_replies()?;
        }
        let now = unix_secs();
        let (cmd, body) = match self.version {
            TuyaVersion::V33 => (
                CMD_CONTROL,
                json!({
                    "devId": self.device_id,
                    "uid": self.device_id,
                    "t": now.to_string(),
                    "dps": dps,
                }),
            ),
            TuyaVersion::V34 | TuyaVersion::V35 => (
                CMD_CONTROL_NEW,
                json!({
                    "protocol": 5,
                    "t": now,
                    "data": { "dps": dps },
                }),
            ),
        };
        let bytes = serde_json::to_vec(&body)?;
        self.write_raw_frame(cmd, &bytes, true).await?;

        self.stream_replies_pending = nowait;
        if !nowait {
            // A streaming session may have many older acknowledgements in flight.
            let expected_seq = self.seqno.wrapping_sub(1);
            timeout(IO_TIMEOUT, async {
                loop {
                    let reply = self.read_next_frame().await?;
                    if reply.cmd == cmd
                        && (self.version == TuyaVersion::V35 || reply.seqno == expected_seq)
                    {
                        anyhow::ensure!(
                            reply.retcode == 0,
                            "device rejected control ({})",
                            reply.retcode
                        );
                        return Ok::<(), anyhow::Error>(());
                    }
                }
            })
            .await
            .context("control acknowledgement timeout")??;
        }
        Ok(())
    }
}

fn status_dps(payload: &[u8]) -> Result<DpsMap> {
    let parsed: Value = serde_json::from_slice(payload).context("invalid status JSON")?;
    let obj = parsed
        .get("dps")
        .or_else(|| parsed.pointer("/data/dps"))
        .and_then(Value::as_object)
        .context("status response missing DPS")?;
    Ok(obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Probe protocol versions (3.3, 3.4, 3.5) and return the first working `(TuyaVersion, DpsMap)`.
pub async fn detect_version(
    device_id: &str,
    ip: &str,
    local_key: &str,
) -> Result<(TuyaVersion, DpsMap)> {
    let mut last_err = anyhow!("no Tuya protocol versions succeeded");
    for ver in TuyaVersion::ALL {
        let mut client = TuyaClient::new(device_id, ip, local_key, ver)?;
        match client.status().await {
            Ok(dps) => return Ok((ver, dps)),
            Err(e) => {
                debug!(version = ver.as_str(), error = %e, "probe failed");
                last_err = e;
            }
        }
    }
    Err(last_err)
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_supports_both_envelopes_and_rejects_missing_dps() {
        let direct = status_dps(br#"{"dps":{"20":false}}"#).unwrap();
        assert_eq!(direct["20"], false);
        assert_eq!(
            status_dps(br#"{"data":{"dps":{"20":false}}}"#).unwrap(),
            direct
        );
        assert!(status_dps(br#"{"data":{}}"#).is_err());
    }
}
