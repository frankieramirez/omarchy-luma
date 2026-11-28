use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::color::SampleRegion;
use crate::config::{BacklightMode, DeviceProfile, Prefs, StreamMode, socket_path};
use crate::tuya::TuyaVersion;

/// Command sent over the local Unix domain socket from CLI or Omarchy widget to `luma daemon`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum IpcCommand {
    Status,
    Reconnect,
    Power {
        #[serde(default)]
        value: PowerAction,
    },
    Desk {
        #[serde(default)]
        value: Option<PowerAction>,
        #[serde(default)]
        brightness: Option<f32>,
        #[serde(default)]
        temp: Option<f32>,
    },
    Backlight {
        value: PowerAction,
    },
    SetMode {
        mode: BacklightMode,
    },
    SetColor {
        #[serde(default)]
        rgb: Option<[u8; 3]>,
        #[serde(default)]
        hue: Option<f32>,
        #[serde(default)]
        saturation: Option<f32>,
        #[serde(default)]
        brightness: Option<f32>,
    },
    SetParam {
        key: String,
        value: serde_json::Value,
    },
    NudgeBrightness {
        delta: f32,
    },
    SelectDevice {
        id: String,
    },
    AddDevice {
        id: String,
        name: String,
        ip: String,
        local_key: String,
        #[serde(default)]
        mac: Option<String>,
        #[serde(default)]
        version: Option<TuyaVersion>,
        #[serde(default)]
        profile: Option<DeviceProfile>,
    },
    QrStart {
        user_code: String,
    },
    QrCancel,
    PairDevice {
        id: String,
        ip: String,
        profile: DeviceProfile,
    },
    SaveScene {
        name: String,
    },
    ApplyScene {
        name: String,
    },
    RetryInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    On,
    Off,
    #[default]
    Toggle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    pub ip: String,
    pub profile: DeviceProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingCloudDevice {
    pub id: String,
    pub name: String,
    pub suggested_ip: String,
}

/// Live state published atomically to `$XDG_RUNTIME_DIR/luma-state.json` and returned over IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonState {
    pub configured: bool,
    pub active_device_id: String,
    pub name: String,
    pub ip: String,
    pub mac: String,
    pub profile: DeviceProfile,
    pub devices: Vec<DeviceSummary>,
    pub connected: bool,
    #[serde(default)]
    pub power_pending: bool,
    #[serde(default)]
    pub input_error: String,
    #[serde(default)]
    pub scenes: Vec<String>,
    pub error: String,
    pub capture_backend: String,
    pub power: bool,
    pub live_hex: String,
    pub active_monitor: String,
    pub monitors: Vec<String>,
    // Setup / QR pairing status for in-panel onboarding
    pub setup_state: String, // "idle" | "waiting_scan" | "discovering" | "needs_ip" | "done" | "error"
    pub setup_message: String,
    pub qr_path: String,
    pub pending_devices: Vec<PendingCloudDevice>,
    // Flattened preferences for zero-overhead QML binding
    pub desk_on: bool,
    pub desk_brightness: f32,
    pub desk_temp: f32,
    pub back_on: bool,
    pub mode: BacklightMode,
    pub hue: f32,
    pub saturation: f32,
    pub brightness: f32,
    pub monitor: String,
    pub region: SampleRegion,
    pub smoothing: f32,
    pub movie_sat: f32,
    pub min_brightness: f32,
    pub music_sensitivity: f32,
    pub speed: f32,
    pub tuya_mode: StreamMode,
}

impl DaemonState {
    pub fn apply_prefs(&mut self, p: &Prefs) {
        self.desk_on = p.desk_on;
        self.desk_brightness = p.desk_brightness;
        self.desk_temp = p.desk_temp;
        self.back_on = p.back_on;
        self.mode = p.mode;
        self.hue = p.hue;
        self.saturation = p.saturation;
        self.brightness = p.brightness;
        self.monitor.clone_from(&p.monitor);
        self.region = p.region;
        self.smoothing = p.smoothing;
        self.movie_sat = p.movie_sat;
        self.min_brightness = p.min_brightness;
        self.music_sensitivity = p.music_sensitivity;
        self.speed = p.speed;
        self.tuya_mode = p.tuya_mode;
        self.power = p.desk_on || p.back_on;
    }
}

/// Send a single IPC command to the running `luma daemon`, auto-starting it if needed.
pub async fn send_ipc(cmd: &IpcCommand) -> Result<DaemonState> {
    let sock = socket_path();
    let stream = if let Ok(s) = connect_sock(&sock).await {
        s
    } else {
        ensure_daemon_started(&sock).await?;
        connect_sock(&sock)
            .await
            .with_context(|| format!("could not connect to luma daemon at {}", sock.display()))?
    };

    let (reader, mut writer) = stream.into_split();
    let mut line = serde_json::to_string(cmd)?;
    line.push('\n');
    timeout(Duration::from_secs(3), writer.write_all(line.as_bytes())).await??;

    let mut buf_reader = BufReader::new(reader);
    let mut resp_line = String::new();
    timeout(Duration::from_secs(5), buf_reader.read_line(&mut resp_line)).await??;
    let reply: serde_json::Value = serde_json::from_str(resp_line.trim())?;
    if let Some(message) = reply
        .get("command_error")
        .and_then(serde_json::Value::as_str)
    {
        anyhow::bail!("{message}");
    }
    let state: DaemonState =
        serde_json::from_value(reply).context("invalid JSON response from luma daemon")?;
    Ok(state)
}

async fn connect_sock(path: &std::path::Path) -> Result<UnixStream> {
    let s = timeout(Duration::from_millis(800), UnixStream::connect(path)).await??;
    Ok(s)
}

async fn ensure_daemon_started(sock: &std::path::Path) -> Result<()> {
    // Try systemd user service first
    let systemd_ok = tokio::process::Command::new("systemctl")
        .args(["--user", "start", "luma.service"])
        .output()
        .await
        .is_ok_and(|o| o.status.success());

    if !systemd_ok && let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("daemon")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    for _ in 0..40 {
        if sock.exists() && connect_sock(sock).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    Ok(())
}
