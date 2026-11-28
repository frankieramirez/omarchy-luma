use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::audio::{AudioMonitorStream, MusicAnalyzer};
use crate::capture::{ScreenCapturer, list_monitors, resolve_monitor};
use crate::color::{
    ColorSmoother, Hsv, RgbGrid, SampleRegion, extract_movie_hsv, hue_delta_deg, white_to_hex,
};
use crate::config::{
    AppConfig, BacklightMode, DeviceConfig, DeviceProfile, Prefs, StreamMode, load_config,
    load_prefs, qr_png_path, save_config, save_json_atomic, save_prefs, socket_path, state_path,
};
use crate::effects::evaluate_effect;
use crate::ipc::{DaemonState, DeviceSummary, IpcCommand, PendingCloudDevice, PowerAction};
use crate::tuya::client::{TuyaClient, detect_version};
use crate::tuya::discovery::discover_lan;
use crate::tuya::sharing::SharingClient;
use crate::tuya::{DpsMap, TuyaVersion, encode_dp24, encode_dp28};

struct SharedState {
    config: AppConfig,
    prefs: Prefs,
    connected: bool,
    error: String,
    capture_backend: String,
    live_hex: String,
    active_monitor: String,
    monitors: Vec<String>,
    setup_state: String,
    setup_message: String,
    qr_path: String,
    pending_devices: Vec<PendingCloudDevice>,
    dirty_desk: bool,
    dirty_back: bool,
    reload_device: bool,
}

impl SharedState {
    fn preview_hex(&self) -> String {
        if self.prefs.back_on {
            Hsv::new(
                self.prefs.hue,
                self.prefs.saturation / 100.0,
                self.prefs.brightness / 100.0,
            )
            .to_preview_hex()
        } else if self.prefs.desk_on {
            white_to_hex(self.prefs.desk_temp, self.prefs.desk_brightness)
        } else {
            "#3a3f4b".to_string()
        }
    }

    fn snapshot(&self) -> DaemonState {
        let active = self.config.active();
        let devices = self
            .config
            .devices
            .iter()
            .map(|d| DeviceSummary {
                id: d.id.clone(),
                name: d.name.clone(),
                ip: d.ip.clone(),
                profile: d.profile,
            })
            .collect();

        let mut st = DaemonState {
            configured: active.is_some(),
            active_device_id: active.map_or_else(String::new, |d| d.id.clone()),
            name: active.map_or_else(|| "Luma".to_string(), |d| d.name.clone()),
            ip: active.map_or_else(String::new, |d| d.ip.clone()),
            mac: active.and_then(|d| d.mac.clone()).unwrap_or_default(),
            profile: active.map_or(DeviceProfile::DualLightBar, |d| d.profile),
            devices,
            connected: self.connected,
            error: self.error.clone(),
            capture_backend: self.capture_backend.clone(),
            power: self.prefs.desk_on || self.prefs.back_on,
            live_hex: self.live_hex.clone(),
            active_monitor: self.active_monitor.clone(),
            monitors: self.monitors.clone(),
            setup_state: self.setup_state.clone(),
            setup_message: self.setup_message.clone(),
            qr_path: self.qr_path.clone(),
            pending_devices: self.pending_devices.clone(),
            desk_on: self.prefs.desk_on,
            desk_brightness: self.prefs.desk_brightness,
            desk_temp: self.prefs.desk_temp,
            back_on: self.prefs.back_on,
            mode: self.prefs.mode,
            hue: self.prefs.hue,
            saturation: self.prefs.saturation,
            brightness: self.prefs.brightness,
            monitor: self.prefs.monitor.clone(),
            region: self.prefs.region,
            smoothing: self.prefs.smoothing,
            movie_sat: self.prefs.movie_sat,
            min_brightness: self.prefs.min_brightness,
            music_sensitivity: self.prefs.music_sensitivity,
            speed: self.prefs.speed,
            tuya_mode: self.prefs.tuya_mode,
        };
        st.apply_prefs(&self.prefs);
        st
    }
}

struct CaptureRequest {
    output: Option<String>,
    reply: tokio::sync::oneshot::Sender<Result<RgbGrid>>,
}

/// Spawn a dedicated OS thread that owns `ScreenCapturer` (so `WaylandCapturer`'s non-Send
/// `EventQueue` + reused `memfd` SHM pool stays alive across frames with zero reallocations).
fn spawn_capture_worker() -> (mpsc::Sender<CaptureRequest>, String) {
    let (tx, mut rx) = mpsc::channel::<CaptureRequest>(2);
    let (init_tx, init_rx) = std::sync::mpsc::channel::<String>();

    std::thread::Builder::new()
        .name("luma-capture".into())
        .spawn(move || {
            let mut cap = ScreenCapturer::new();
            let _ = init_tx.send(cap.backend_name().to_string());
            while let Some(req) = rx.blocking_recv() {
                let res = cap.capture(req.output.as_deref());
                let _ = req.reply.send(res);
            }
        })
        .expect("failed to spawn capture worker thread");

    let backend = init_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|_| "grim".to_string());
    (tx, backend)
}

pub async fn run_daemon() -> Result<()> {
    let config = load_config().unwrap_or_default();
    let prefs = load_prefs();
    let initial_monitors: Vec<String> = list_monitors().into_iter().map(|(n, _)| n).collect();
    let (cap_tx, backend_name) = spawn_capture_worker();
    info!(backend = %backend_name, "screen capture worker initialized");

    let shared = Arc::new(Mutex::new(SharedState {
        config,
        prefs,
        connected: false,
        error: String::new(),
        capture_backend: backend_name,
        live_hex: "#00dcff".to_string(),
        active_monitor: String::new(),
        monitors: initial_monitors,
        setup_state: "idle".to_string(),
        setup_message: String::new(),
        qr_path: String::new(),
        pending_devices: Vec::new(),
        dirty_desk: false,
        dirty_back: true,
        reload_device: true,
    }));
    {
        let mut s = shared.lock().unwrap();
        s.live_hex = s.preview_hex();
        let _ = save_json_atomic(&state_path(), &s.snapshot());
    }

    let wake = Arc::new(Notify::new());
    let qr_task: Arc<Mutex<Option<JoinHandle<()>>>> = Arc::new(Mutex::new(None));

    // Bind Unix socket for CLI & Omarchy widget IPC
    let sock = socket_path();
    if sock.exists() {
        let _ = std::fs::remove_file(&sock);
    }
    let listener = UnixListener::bind(&sock)?;
    let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
    info!(socket = %sock.display(), "luma daemon listening");

    let ipc_shared = Arc::clone(&shared);
    let ipc_wake = Arc::clone(&wake);
    let ipc_qr = Arc::clone(&qr_task);
    let ipc_handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let st = Arc::clone(&ipc_shared);
            let wk = Arc::clone(&ipc_wake);
            let qr = Arc::clone(&ipc_qr);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.is_ok() && !line.trim().is_empty() {
                    let resp = match serde_json::from_str::<IpcCommand>(line.trim()) {
                        Ok(cmd) => handle_ipc_command(cmd, &st, &wk, &qr),
                        Err(e) => {
                            let mut s = st.lock().unwrap();
                            s.error = format!("bad command: {e}");
                            s.snapshot()
                        }
                    };
                    if let Ok(mut body) = serde_json::to_string(&resp) {
                        body.push('\n');
                        let _ = w.write_all(body.as_bytes()).await;
                    }
                }
            });
        }
    });

    let loop_shared = Arc::clone(&shared);
    let loop_wake = Arc::clone(&wake);
    let control_handle = tokio::spawn(async move {
        control_loop(loop_shared, loop_wake, cap_tx).await;
    });

    // Wait for SIGINT / SIGTERM
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    info!("shutting down luma daemon");

    ipc_handle.abort();
    control_handle.abort();
    if let Some(h) = qr_task.lock().unwrap().take() {
        h.abort();
    }
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

fn handle_ipc_command(
    cmd: IpcCommand,
    shared: &Arc<Mutex<SharedState>>,
    wake: &Arc<Notify>,
    qr_task: &Arc<Mutex<Option<JoinHandle<()>>>>,
) -> DaemonState {
    match cmd {
        IpcCommand::Status => {
            let mons: Vec<String> = list_monitors().into_iter().map(|(n, _)| n).collect();
            let mut s = shared.lock().unwrap();
            if !mons.is_empty() {
                s.monitors = mons;
            }
            let snap = s.snapshot();
            let _ = save_json_atomic(&state_path(), &snap);
            return snap;
        }
        IpcCommand::QrStart { user_code } => {
            start_qr_background(user_code, Arc::clone(shared), Arc::clone(wake), qr_task);
            let s = shared.lock().unwrap();
            return s.snapshot();
        }
        IpcCommand::QrCancel => {
            if let Some(h) = qr_task.lock().unwrap().take() {
                h.abort();
            }
            let mut s = shared.lock().unwrap();
            s.setup_state = "idle".to_string();
            s.setup_message.clear();
            s.qr_path.clear();
            let snap = s.snapshot();
            let _ = save_json_atomic(&state_path(), &snap);
            return snap;
        }
        _ => {}
    }

    let mut s = shared.lock().unwrap();
    let mut save_p = false;
    let mut save_c = false;

    match cmd {
        IpcCommand::Reconnect => {
            s.reload_device = true;
            s.dirty_desk = s.prefs.desk_on;
            s.dirty_back = s.prefs.back_on;
        }
        IpcCommand::Power { value } => {
            let currently_on = s.prefs.desk_on || s.prefs.back_on;
            let want_on = match value {
                PowerAction::On => true,
                PowerAction::Off => false,
                PowerAction::Toggle => !currently_on,
            };
            if want_on {
                let ld = s.prefs.last_desk_on;
                let mut lb = s.prefs.last_back_on;
                if !ld && !lb {
                    lb = true;
                }
                s.prefs.desk_on = ld;
                s.prefs.back_on = lb;
            } else {
                if currently_on {
                    s.prefs.last_desk_on = s.prefs.desk_on;
                    s.prefs.last_back_on = s.prefs.back_on;
                }
                s.prefs.desk_on = false;
                s.prefs.back_on = false;
            }
            s.dirty_desk = true;
            s.dirty_back = true;
            save_p = true;
        }
        IpcCommand::Desk {
            value,
            brightness,
            temp,
        } => {
            if let Some(v) = value {
                s.prefs.desk_on = match v {
                    PowerAction::On => true,
                    PowerAction::Off => false,
                    PowerAction::Toggle => !s.prefs.desk_on,
                };
            }
            if let Some(b) = brightness {
                s.prefs.desk_brightness = b.clamp(1.0, 100.0);
                s.prefs.desk_on = true;
            }
            if let Some(t) = temp {
                s.prefs.desk_temp = t.clamp(0.0, 100.0);
                s.prefs.desk_on = true;
            }
            s.dirty_desk = true;
            save_p = true;
        }
        IpcCommand::Backlight { value } => {
            s.prefs.back_on = match value {
                PowerAction::On => true,
                PowerAction::Off => false,
                PowerAction::Toggle => !s.prefs.back_on,
            };
            s.dirty_back = true;
            save_p = true;
        }
        IpcCommand::SetMode { mode } => {
            s.prefs.mode = mode;
            s.prefs.back_on = true;
            s.dirty_back = true;
            save_p = true;
        }
        IpcCommand::SetColor {
            rgb,
            hue,
            saturation,
            brightness,
        } => {
            if let Some([r, g, b]) = rgb {
                let hsv = Hsv::from_rgb(r, g, b);
                s.prefs.hue = hsv.h;
                s.prefs.saturation = hsv.s * 100.0;
                if brightness.is_none() {
                    s.prefs.brightness = (hsv.v * 100.0).max(2.0);
                }
            }
            if let Some(h) = hue {
                s.prefs.hue = h.rem_euclid(360.0);
            }
            if let Some(sat) = saturation {
                s.prefs.saturation = sat.clamp(0.0, 100.0);
            }
            if let Some(b) = brightness {
                s.prefs.brightness = b.clamp(2.0, 100.0);
            }
            s.prefs.mode = BacklightMode::Color;
            s.prefs.back_on = true;
            s.dirty_back = true;
            save_p = true;
        }
        IpcCommand::SetParam { key, value } => {
            let as_f32 = value
                .as_f64()
                .map(|v| v as f32)
                .or_else(|| value.as_str().and_then(|s| s.parse::<f32>().ok()));
            let as_str = value.as_str();
            match key.as_str() {
                "brightness" => {
                    if let Some(v) = as_f32 {
                        s.prefs.brightness = v.clamp(2.0, 100.0);
                        s.dirty_back = true;
                        save_p = true;
                    }
                }
                "desk_brightness" => {
                    if let Some(v) = as_f32 {
                        s.prefs.desk_brightness = v.clamp(1.0, 100.0);
                        s.dirty_desk = true;
                        save_p = true;
                    }
                }
                "desk_temp" => {
                    if let Some(v) = as_f32 {
                        s.prefs.desk_temp = v.clamp(0.0, 100.0);
                        s.dirty_desk = true;
                        save_p = true;
                    }
                }
                "monitor" => {
                    if let Some(m) = as_str {
                        s.prefs.monitor = m.to_string();
                        s.dirty_back = true;
                        save_p = true;
                    }
                }
                "region" => {
                    if let Some(r) = as_str.and_then(SampleRegion::from_str_opt) {
                        s.prefs.region = r;
                        save_p = true;
                    }
                }
                "smoothing" => {
                    if let Some(v) = as_f32 {
                        s.prefs.smoothing = v.clamp(0.0, 0.85);
                        save_p = true;
                    }
                }
                "movie_sat" => {
                    if let Some(v) = as_f32 {
                        s.prefs.movie_sat = v.clamp(0.7, 2.0);
                        save_p = true;
                    }
                }
                "min_brightness" => {
                    if let Some(v) = as_f32 {
                        s.prefs.min_brightness = v.clamp(2.0, 60.0);
                        save_p = true;
                    }
                }
                "music_sensitivity" => {
                    if let Some(v) = as_f32 {
                        s.prefs.music_sensitivity = v.clamp(0.2, 3.0);
                        save_p = true;
                    }
                }
                "speed" => {
                    if let Some(v) = as_f32 {
                        s.prefs.speed = v.clamp(0.2, 3.0);
                        save_p = true;
                    }
                }
                "tuya_mode" => {
                    if let Some(m) = as_str {
                        s.prefs.tuya_mode = match m {
                            "direct" => StreamMode::Direct,
                            "dp24" => StreamMode::Dp24,
                            _ => StreamMode::Gradient,
                        };
                        save_p = true;
                    }
                }
                _ => {}
            }
        }
        IpcCommand::NudgeBrightness { delta } => {
            if s.prefs.back_on {
                s.prefs.brightness = (s.prefs.brightness + delta).clamp(2.0, 100.0);
                s.dirty_back = true;
            } else if s.prefs.desk_on {
                s.prefs.desk_brightness = (s.prefs.desk_brightness + delta).clamp(1.0, 100.0);
                s.dirty_desk = true;
            }
            save_p = true;
        }
        IpcCommand::SelectDevice { id } => {
            if s.config.devices.iter().any(|d| d.id == id || d.name == id) {
                s.config.active_device = Some(id);
                s.reload_device = true;
                s.dirty_desk = s.prefs.desk_on;
                s.dirty_back = s.prefs.back_on;
                save_c = true;
            }
        }
        IpcCommand::AddDevice {
            id,
            name,
            ip,
            local_key,
            mac,
            version,
            profile,
        } => {
            s.config.upsert_device(DeviceConfig {
                id: id.clone(),
                name,
                ip,
                mac,
                local_key,
                version: version.unwrap_or(TuyaVersion::V33),
                profile: profile.unwrap_or(DeviceProfile::DualLightBar),
            });
            s.config.active_device = Some(id);
            s.pending_devices.clear();
            s.setup_state = "done".to_string();
            s.setup_message = "Device saved and connecting...".to_string();
            s.reload_device = true;
            s.dirty_back = true;
            save_c = true;
        }
        IpcCommand::Status | IpcCommand::QrStart { .. } | IpcCommand::QrCancel => {}
    }

    if save_c {
        let _ = save_config(&s.config);
    }
    if save_p {
        let _ = save_prefs(&s.prefs);
    }
    s.live_hex = s.preview_hex();
    let snap = s.snapshot();
    let _ = save_json_atomic(&state_path(), &snap);
    drop(s);
    wake.notify_one();
    snap
}

fn start_qr_background(
    user_code: String,
    shared: Arc<Mutex<SharedState>>,
    wake: Arc<Notify>,
    qr_task: &Arc<Mutex<Option<JoinHandle<()>>>>,
) {
    if let Some(old) = qr_task.lock().unwrap().take() {
        old.abort();
    }

    {
        let mut s = shared.lock().unwrap();
        s.setup_state = "starting".to_string();
        s.setup_message = "Requesting QR code from Tuya...".to_string();
        s.qr_path.clear();
        s.pending_devices.clear();
        let _ = save_json_atomic(&state_path(), &s.snapshot());
    }

    let handle = tokio::spawn(async move {
        let Ok(client) = SharingClient::new() else {
            set_setup_err(&shared, "Failed to initialize HTTP client");
            return;
        };

        let session = match client.start_qr_login(&user_code).await {
            Ok(sess) => sess,
            Err(e) => {
                set_setup_err(&shared, &e.to_string());
                return;
            }
        };

        let png = qr_png_path();
        if let Err(e) = SharingClient::render_qr_png(&session.qr_uri, &png) {
            set_setup_err(&shared, &e.to_string());
            return;
        }

        {
            let mut s = shared.lock().unwrap();
            s.setup_state = "waiting_scan".to_string();
            s.setup_message = "Scan in Smart Life / Tuya / Colorpanda app (Me -> Scan)".to_string();
            s.qr_path = png.display().to_string();
            let _ = save_json_atomic(&state_path(), &s.snapshot());
        }

        // Poll for up to 3 minutes
        let mut tokens = None;
        for _ in 0..90 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            match client.poll_qr_login(&session).await {
                Ok(Some(t)) => {
                    tokens = Some(t);
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    warn!(error = %e, "QR poll error");
                }
            }
        }

        let Some(tokens) = tokens else {
            set_setup_err(&shared, "QR code expired before scan was confirmed");
            return;
        };

        {
            let mut s = shared.lock().unwrap();
            s.setup_state = "discovering".to_string();
            s.setup_message = "Authenticated! Fetching devices & scanning LAN...".to_string();
            let _ = save_json_atomic(&state_path(), &s.snapshot());
        }

        let cloud_devs = match client.fetch_devices(&tokens).await {
            Ok(d) if !d.is_empty() => d,
            Ok(_) => {
                set_setup_err(&shared, "No Tuya devices found in your account");
                return;
            }
            Err(e) => {
                set_setup_err(&shared, &e.to_string());
                return;
            }
        };

        let lan_devs = discover_lan(Duration::from_secs(4)).await;
        let mut auto_added = 0usize;
        let mut needs_ip = Vec::new();

        for cd in cloud_devs {
            if let Some(lan) = lan_devs.iter().find(|l| l.id == cd.id) {
                let ver = TuyaVersion::parse(&lan.version).unwrap_or(TuyaVersion::V33);
                let detected_ver = detect_version(&cd.id, &lan.ip, &cd.local_key)
                    .await
                    .map_or(ver, |(v, _)| v);
                let mut s = shared.lock().unwrap();
                s.config.upsert_device(DeviceConfig {
                    id: cd.id,
                    name: cd.name,
                    ip: lan.ip.clone(),
                    mac: None,
                    local_key: cd.local_key,
                    version: detected_ver,
                    profile: DeviceProfile::DualLightBar,
                });
                let _ = save_config(&s.config);
                auto_added += 1;
            } else {
                needs_ip.push(PendingCloudDevice {
                    id: cd.id,
                    name: cd.name,
                    local_key: cd.local_key,
                    suggested_ip: String::new(),
                });
            }
        }

        {
            let mut s = shared.lock().unwrap();
            s.qr_path.clear();
            if auto_added > 0 {
                s.setup_state = "done".to_string();
                s.setup_message = format!("Paired {auto_added} device(s) automatically!");
                s.reload_device = true;
                s.dirty_back = true;
            } else {
                s.setup_state = "needs_ip".to_string();
                s.setup_message =
                    "Found device key! Enter its LAN IP (e.g. 192.168.1.x) from your router:"
                        .to_string();
                s.pending_devices = needs_ip;
            }
            let _ = save_json_atomic(&state_path(), &s.snapshot());
        }
        wake.notify_one();
    });

    *qr_task.lock().unwrap() = Some(handle);
}

fn set_setup_err(shared: &Arc<Mutex<SharedState>>, msg: &str) {
    let mut s = shared.lock().unwrap();
    s.setup_state = "error".to_string();
    s.setup_message = msg.to_string();
    s.qr_path.clear();
    let _ = save_json_atomic(&state_path(), &s.snapshot());
}

struct HardwareDriver {
    client: Option<TuyaClient>,
    profile: DeviceProfile,
    hw_desk_on: bool,
    hw_back_on: bool,
    hw_work_mode: String,
    last_sent_hsv: Option<Hsv>,
    last_state_write: Instant,
}

impl HardwareDriver {
    fn new() -> Self {
        Self {
            client: None,
            profile: DeviceProfile::DualLightBar,
            hw_desk_on: false,
            hw_back_on: false,
            hw_work_mode: String::new(),
            last_sent_hsv: None,
            last_state_write: Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
        }
    }

    async fn connect_active(&mut self, shared: &Arc<Mutex<SharedState>>) -> bool {
        let dev = {
            let s = shared.lock().unwrap();
            s.config.active().cloned()
        };
        let Some(dev) = dev else {
            let mut s = shared.lock().unwrap();
            s.connected = false;
            s.error = "No light configured yet — click Setup to pair".to_string();
            let _ = save_json_atomic(&state_path(), &s.snapshot());
            return false;
        };

        self.profile = dev.profile;
        match TuyaClient::new(&dev.id, &dev.ip, &dev.local_key, dev.version) {
            Ok(mut c) => match c.status().await {
                Ok(dps) => {
                    self.hw_work_mode = dps
                        .get("21")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    self.client = Some(c);
                    let mut s = shared.lock().unwrap();
                    s.connected = true;
                    s.error.clear();
                    let _ = save_json_atomic(&state_path(), &s.snapshot());
                    info!(device = %dev.name, ip = %dev.ip, version = dev.version.as_str(), "connected to Tuya light");
                    true
                }
                Err(e) => {
                    self.client = None;
                    let mut s = shared.lock().unwrap();
                    s.connected = false;
                    s.error = format!("Unreachable ({}): {e}", dev.ip);
                    let _ = save_json_atomic(&state_path(), &s.snapshot());
                    false
                }
            },
            Err(e) => {
                self.client = None;
                let mut s = shared.lock().unwrap();
                s.connected = false;
                s.error = e.to_string();
                let _ = save_json_atomic(&state_path(), &s.snapshot());
                false
            }
        }
    }

    async fn send_dps(
        &mut self,
        shared: &Arc<Mutex<SharedState>>,
        dps: &DpsMap,
        nowait: bool,
    ) -> bool {
        if self.client.is_none() && !self.connect_active(shared).await {
            return false;
        }
        if let Some(c) = self.client.as_mut() {
            if c.set_dps(dps, nowait).await.is_ok() {
                if let Some(m) = dps.get("21").and_then(Value::as_str) {
                    self.hw_work_mode = m.to_string();
                }
                return true;
            }
            c.disconnect();
        }
        self.client = None;
        if self.connect_active(shared).await
            && let Some(c) = self.client.as_mut()
            && c.set_dps(dps, nowait).await.is_ok()
        {
            if let Some(m) = dps.get("21").and_then(Value::as_str) {
                self.hw_work_mode = m.to_string();
            }
            return true;
        }
        false
    }

    async fn sync_switches(
        &mut self,
        shared: &Arc<Mutex<SharedState>>,
        prefs: &Prefs,
        desk_dirty: bool,
        back_dirty: bool,
    ) {
        let want_desk = self.profile.has_desk_light() && prefs.desk_on;
        let want_back = prefs.back_on;
        let b_val = (prefs.desk_brightness * 10.0).round().clamp(10.0, 1000.0) as u32;
        let t_val = (prefs.desk_temp * 10.0).round().clamp(0.0, 1000.0) as u32;
        let cur_hsv = Hsv::new(
            prefs.hue,
            prefs.saturation / 100.0,
            prefs.brightness / 100.0,
        );

        // Case 1: Both OFF — always park DP 21 in "colour" before DP 20=false so a future
        // backlight-only wake never accidentally lights up the front desk lamp.
        if !want_desk && !want_back {
            let _ = self
                .send_dps(shared, &dps_from(&[("21", json!("colour"))]), false)
                .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = self
                .send_dps(shared, &dps_from(&[("20", json!(false))]), false)
                .await;
            self.hw_desk_on = false;
            self.hw_back_on = false;
            self.publish_hex(shared, "#3a3f4b", true);
            return;
        }

        // Case 2: Dual-zone bar — Desk Light turned OFF while Backlight stays ON
        if self.profile.is_dual_zone() && !want_desk && want_back && (self.hw_desk_on || desk_dirty)
        {
            let _ = self
                .send_dps(shared, &dps_from(&[("21", json!("colour"))]), false)
                .await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            let _ = self
                .send_dps(shared, &dps_from(&[("20", json!(false))]), false)
                .await;
            tokio::time::sleep(Duration::from_millis(180)).await;
            let _ = self
                .send_dps(
                    shared,
                    &dps_from(&[
                        ("20", json!(true)),
                        ("21", json!("colour")),
                        ("24", json!(encode_dp24(cur_hsv))),
                    ]),
                    true,
                )
                .await;
            self.hw_desk_on = false;
            self.hw_back_on = true;
            self.last_sent_hsv = None;
            return;
        }

        // Case 3: Desk Light ON, Backlight OFF
        if want_desk && !want_back {
            if self.profile.is_dual_zone() && (self.hw_back_on || back_dirty) {
                let _ = self
                    .send_dps(
                        shared,
                        &dps_from(&[("21", json!("colour")), ("24", json!("000000000000"))]),
                        true,
                    )
                    .await;
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            let _ = self
                .send_dps(
                    shared,
                    &dps_from(&[
                        ("20", json!(true)),
                        ("21", json!("white")),
                        ("22", json!(b_val)),
                        ("23", json!(t_val)),
                    ]),
                    true,
                )
                .await;
            self.hw_desk_on = true;
            self.hw_back_on = false;
            let hex = white_to_hex(prefs.desk_temp, prefs.desk_brightness);
            self.publish_hex(shared, &hex, true);
            return;
        }

        // Case 4: Both ON (dual-zone)
        if want_desk && want_back {
            if desk_dirty || !self.hw_desk_on {
                let _ = self
                    .send_dps(
                        shared,
                        &dps_from(&[
                            ("20", json!(true)),
                            ("21", json!("white")),
                            ("22", json!(b_val)),
                            ("23", json!(t_val)),
                        ]),
                        true,
                    )
                    .await;
                self.hw_desk_on = true;
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = self
                    .send_dps(shared, &dps_from(&[("21", json!("colour"))]), true)
                    .await;
            }
            if back_dirty || !self.hw_back_on {
                let _ = self
                    .send_dps(
                        shared,
                        &dps_from(&[
                            ("20", json!(true)),
                            ("21", json!("colour")),
                            ("24", json!(encode_dp24(cur_hsv))),
                        ]),
                        true,
                    )
                    .await;
                self.hw_back_on = true;
                self.last_sent_hsv = None;
                if prefs.mode == BacklightMode::Color {
                    self.publish_hex(shared, &cur_hsv.to_preview_hex(), true);
                }
            }
            return;
        }

        // Case 5: Desk Light OFF, Backlight ON — always include DP 24 alongside DP 20+21
        if !want_desk && want_back && (back_dirty || !self.hw_back_on) {
            let _ = self
                .send_dps(
                    shared,
                    &dps_from(&[
                        ("20", json!(true)),
                        ("21", json!("colour")),
                        ("24", json!(encode_dp24(cur_hsv))),
                    ]),
                    true,
                )
                .await;
            self.hw_back_on = true;
            self.last_sent_hsv = None;
            if prefs.mode == BacklightMode::Color {
                self.publish_hex(shared, &cur_hsv.to_preview_hex(), true);
            }
        }
    }

    async fn send_stream_hsv(
        &mut self,
        shared: &Arc<Mutex<SharedState>>,
        hsv: Hsv,
        stream_mode: StreamMode,
        force: bool,
    ) {
        if !force
            && let Some(last) = self.last_sent_hsv
            && hue_delta_deg(hsv.h, last.h) < 1.8
            && (hsv.s - last.s).abs() < 0.018
            && (hsv.v - last.v).abs() < 0.018
        {
            return;
        }

        if self.hw_work_mode != "colour" {
            let _ = self
                .send_dps(
                    shared,
                    &dps_from(&[("20", json!(true)), ("21", json!("colour"))]),
                    true,
                )
                .await;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        let dps = match stream_mode {
            StreamMode::Dp24 => dps_from(&[("24", json!(encode_dp24(hsv)))]),
            StreamMode::Direct => dps_from(&[("28", json!(encode_dp28(hsv, false)))]),
            StreamMode::Gradient => dps_from(&[("28", json!(encode_dp28(hsv, true)))]),
        };

        if self.send_dps(shared, &dps, true).await {
            self.last_sent_hsv = Some(hsv);
            self.publish_hex(shared, &hsv.to_preview_hex(), false);
        }
    }

    fn publish_hex(&mut self, shared: &Arc<Mutex<SharedState>>, hex: &str, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_state_write) < Duration::from_millis(200) {
            return;
        }
        self.last_state_write = now;
        let mut s = shared.lock().unwrap();
        s.live_hex = hex.to_string();
        let _ = save_json_atomic(&state_path(), &s.snapshot());
    }
}

async fn control_loop(
    shared: Arc<Mutex<SharedState>>,
    wake: Arc<Notify>,
    cap_tx: mpsc::Sender<CaptureRequest>,
) {
    let mut hw = HardwareDriver::new();
    let mut smoother = ColorSmoother::new(0.35);
    let mut music = MusicAnalyzer::new();
    let mut audio_stream: Option<AudioMonitorStream> = None;

    let mut last_effective_mode: Option<BacklightMode> = None;
    let mut last_mon_refresh = Instant::now()
        .checked_sub(Duration::from_secs(10))
        .unwrap_or_else(Instant::now);
    let mut cached_mons: Vec<(String, bool)> = Vec::new();
    let mut phase = 0.0f32;
    let mut last_tick = Instant::now();

    loop {
        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f32().clamp(0.01, 0.5);
        last_tick = now;

        let (prefs, desk_dirty, back_dirty, reload_dev, has_device) = {
            let mut s = shared.lock().unwrap();
            let dd = s.dirty_desk;
            let bd = s.dirty_back;
            let rd = s.reload_device;
            s.dirty_desk = false;
            s.dirty_back = false;
            s.reload_device = false;
            (s.prefs.clone(), dd, bd, rd, s.config.active().is_some())
        };

        if !has_device {
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            continue;
        }

        if reload_dev {
            hw.connect_active(&shared).await;
        }

        if desk_dirty || back_dirty {
            hw.sync_switches(&shared, &prefs, desk_dirty, back_dirty)
                .await;
        }

        let effective = if prefs.back_on {
            Some(prefs.mode)
        } else {
            None
        };
        if effective != last_effective_mode {
            if last_effective_mode == Some(BacklightMode::Music)
                && effective != Some(BacklightMode::Music)
                && let Some(stream) = audio_stream.take()
            {
                stream.stop().await;
            }
            smoother.reset();
            hw.last_sent_hsv = None;
            last_effective_mode = effective;
        }

        match effective {
            None | Some(BacklightMode::Color) => {
                tokio::select! {
                    () = wake.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
            }
            Some(BacklightMode::Movie) => {
                let frame_start = Instant::now();
                if frame_start.duration_since(last_mon_refresh) > Duration::from_secs(2)
                    || cached_mons.is_empty()
                {
                    cached_mons = list_monitors();
                    let resolved = resolve_monitor(&prefs.monitor, &cached_mons);
                    {
                        let mut s = shared.lock().unwrap();
                        if !cached_mons.is_empty() {
                            s.monitors = cached_mons.iter().map(|(n, _)| n.clone()).collect();
                        }
                        s.active_monitor = resolved.unwrap_or_else(|| "all".to_string());
                    }
                    last_mon_refresh = frame_start;
                }

                let target_output = resolve_monitor(&prefs.monitor, &cached_mons);
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                if cap_tx
                    .send(CaptureRequest {
                        output: target_output,
                        reply: reply_tx,
                    })
                    .await
                    .is_ok()
                    && let Ok(Ok(grid)) = reply_rx.await
                {
                    smoother.set_smoothing(prefs.smoothing);
                    let min_b = (prefs.min_brightness / 100.0).clamp(0.02, 0.8);
                    let max_b = (prefs.brightness / 100.0).clamp(min_b, 1.0);
                    let raw_hsv =
                        extract_movie_hsv(&grid, prefs.region, prefs.movie_sat, min_b, max_b);
                    let smooth = smoother.update(raw_hsv);
                    hw.send_stream_hsv(&shared, smooth, prefs.tuya_mode, back_dirty)
                        .await;
                }

                // Target ~12 Hz (83ms cadence) for silky-smooth Tuya hardware-gradient updates
                let elapsed = frame_start.elapsed();
                let wait = Duration::from_millis(83).saturating_sub(elapsed);
                if !wait.is_zero() {
                    tokio::select! {
                        () = wake.notified() => {}
                        () = tokio::time::sleep(wait) => {}
                    }
                }
            }
            Some(BacklightMode::Music) => {
                if audio_stream.is_none() {
                    match AudioMonitorStream::start().await {
                        Ok(st) => audio_stream = Some(st),
                        Err(e) => {
                            {
                                let mut s = shared.lock().unwrap();
                                s.error = format!("Audio: {e}");
                                let _ = save_json_atomic(&state_path(), &s.snapshot());
                            }
                            tokio::select! {
                                () = wake.notified() => {}
                                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                            }
                            continue;
                        }
                    }
                }

                if let Some(stream) = audio_stream.as_mut() {
                    tokio::select! {
                        () = wake.notified() => {}
                        res = stream.read_samples() => {
                            match res {
                                Ok(samples) => {
                                    let hsv = music.process_frame(
                                        samples,
                                        dt,
                                        prefs.music_sensitivity,
                                        prefs.brightness / 100.0,
                                    );
                                    hw.send_stream_hsv(&shared, hsv, prefs.tuya_mode, back_dirty).await;
                                }
                                Err(_) => {
                                    if let Some(st) = audio_stream.take() {
                                        st.stop().await;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Some(
                eff @ (BacklightMode::Aurora
                | BacklightMode::Fire
                | BacklightMode::Ocean
                | BacklightMode::Prism),
            ) => {
                phase += dt * prefs.speed.clamp(0.2, 3.0);
                let (hsv, wait_ms) = evaluate_effect(eff, phase, prefs.brightness / 100.0);
                hw.send_stream_hsv(&shared, hsv, prefs.tuya_mode, back_dirty)
                    .await;
                tokio::select! {
                    () = wake.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                }
            }
        }
    }
}

fn dps_from(entries: &[(&str, Value)]) -> DpsMap {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}
