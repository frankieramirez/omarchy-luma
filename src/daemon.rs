use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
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
    AppConfig, BacklightMode, DeviceConfig, DeviceProfile, PreferenceBook, Prefs, StreamMode,
    load_config, qr_png_path, save_config, save_json_atomic, socket_path, state_path,
};
use crate::effects::evaluate_effect;
use crate::ipc::{DaemonState, DeviceSummary, IpcCommand, PendingCloudDevice, PowerAction};
use crate::tuya::client::{TuyaClient, detect_version};
use crate::tuya::discovery::discover_lan;
use crate::tuya::sharing::SharingClient;
use crate::tuya::{DpsMap, TuyaVersion, encode_dp24, encode_dp28};

struct PairCandidate {
    summary: PendingCloudDevice,
    local_key: String,
}

struct SharedState {
    config: AppConfig,
    prefs: Prefs,
    connected: bool,
    error: String,
    capture_backend: String,
    live_hex: String,
    active_monitor: String,
    monitors: Vec<(String, bool)>,
    setup_state: String,
    setup_message: String,
    qr_path: String,
    pending_devices: Vec<PairCandidate>,
    book: PreferenceBook,
    adopt_device_state: bool,
    revision: u64,
    power_pending: bool,
    input_error: String,
    retry_input: bool,
    pairing_generation: u64,
    dirty_desk: bool,
    dirty_back: bool,
    reload_device: bool,
}

impl SharedState {
    fn activate(&mut self, config: AppConfig) {
        self.config = config;
        let saved = self
            .config
            .active()
            .and_then(|d| self.book.devices.get(&d.id));
        self.adopt_device_state = saved.is_none();
        self.prefs = saved.cloned().unwrap_or_else(|| Prefs {
            back_on: false,
            ..Prefs::default()
        });
        self.connected = false;
        self.power_pending = self.config.active().is_some();
        self.error.clear();
        self.input_error.clear();
        self.active_monitor.clear();
        self.reload_device = true;
        self.dirty_desk = true;
        self.dirty_back = true;
        self.revision += 1;
        self.live_hex = self.preview_hex();
    }

    fn save_preferences(&mut self) -> Result<()> {
        if let Some(dev) = self.config.active() {
            let mut book = self.book.clone();
            book.devices.insert(dev.id.clone(), self.prefs.clone());
            book.save()?;
            self.book = book;
        }
        Ok(())
    }

    fn publish(&self) {
        if let Err(e) = save_json_atomic(&state_path(), &self.snapshot()) {
            warn!(error = %e, "could not publish widget state");
        }
    }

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
            monitors: self.monitors.iter().map(|(name, _)| name.clone()).collect(),
            setup_state: self.setup_state.clone(),
            setup_message: self.setup_message.clone(),
            qr_path: self.qr_path.clone(),
            pending_devices: self
                .pending_devices
                .iter()
                .map(|p| p.summary.clone())
                .collect(),
            scenes: active
                .and_then(|d| self.book.scenes.get(&d.id))
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default(),
            power_pending: self.power_pending,
            input_error: self.input_error.clone(),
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
    reset: bool,
    output: Option<String>,
    reply: tokio::sync::oneshot::Sender<Result<(RgbGrid, String)>>,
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
                if req.reply.is_closed() {
                    continue;
                }
                if req.reset {
                    cap = ScreenCapturer::new();
                }
                let res = cap
                    .capture(req.output.as_deref())
                    .map(|grid| (grid, cap.backend_name().to_owned()));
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
    let config = load_config()?;
    let book = PreferenceBook::load(config.active())?;
    let (cap_tx, backend_name) = spawn_capture_worker();
    info!(backend = %backend_name, "screen capture worker initialized");

    let shared = Arc::new(Mutex::new(SharedState {
        config: AppConfig::default(),
        prefs: Prefs::default(),
        book,
        adopt_device_state: true,
        revision: 0,
        power_pending: false,
        input_error: String::new(),
        retry_input: false,
        pairing_generation: 0,
        connected: false,
        error: String::new(),
        capture_backend: backend_name,
        live_hex: "#00dcff".to_string(),
        active_monitor: String::new(),
        monitors: Vec::new(),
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
        s.activate(config);
        s.publish();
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
                    let result = serde_json::from_str::<IpcCommand>(line.trim())
                        .map_err(anyhow::Error::from)
                        .and_then(|cmd| handle_ipc_command(cmd, &st, &wk, &qr));
                    let response = match result {
                        Ok(state) => serde_json::to_string(&state),
                        Err(e) => serde_json::to_string(&json!({"command_error": e.to_string()})),
                    };
                    if let Ok(mut body) = response {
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

    // Monitor discovery can stall independently of both the lamp and the compositor.
    let monitor_shared = Arc::clone(&shared);
    let monitor_handle = tokio::spawn(async move {
        loop {
            let monitors = tokio::task::spawn_blocking(list_monitors)
                .await
                .unwrap_or_default();
            let interval = {
                let mut s = monitor_shared.lock().unwrap();
                if monitors != s.monitors {
                    s.monitors = monitors;
                    s.publish();
                }
                if s.prefs.back_on && s.prefs.mode == BacklightMode::Movie {
                    2
                } else {
                    5
                }
            };
            tokio::time::sleep(Duration::from_secs(interval)).await;
        }
    });

    // Wait for SIGINT / SIGTERM
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    info!("shutting down luma daemon");

    monitor_handle.abort();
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
) -> Result<DaemonState> {
    match cmd {
        IpcCommand::Status => {
            return Ok(shared.lock().unwrap().snapshot());
        }
        IpcCommand::QrStart { user_code } => {
            start_qr_background(user_code, Arc::clone(shared), Arc::clone(wake), qr_task)?;
            let s = shared.lock().unwrap();
            return Ok(s.snapshot());
        }
        IpcCommand::PairDevice { id, ip, profile } => {
            return pair_candidate(shared, wake, qr_task, &id, &ip, profile);
        }
        IpcCommand::QrCancel => {
            let mut task = qr_task.lock().unwrap();
            if let Some(h) = task.take() {
                h.abort();
            }
            let mut s = shared.lock().unwrap();
            s.pairing_generation += 1;
            s.pending_devices.clear();
            let _ = std::fs::remove_file(qr_png_path());
            s.setup_state = "idle".to_string();
            s.setup_message.clear();
            s.qr_path.clear();
            let snap = s.snapshot();
            let _ = save_json_atomic(&state_path(), &snap);
            return Ok(snap);
        }
        _ => {}
    }

    let mut s = shared.lock().unwrap();
    let mut save_p = false;
    let previous = s.prefs.clone();
    let pending = (s.dirty_desk, s.dirty_back);
    let desk_command = matches!(cmd, IpcCommand::Desk { .. });

    match cmd {
        IpcCommand::Reconnect => {
            s.reload_device = true;
            s.dirty_desk = true;
            s.dirty_back = true;
            s.connected = false;
        }
        IpcCommand::Power { value } => {
            let currently_on = s.prefs.desk_on || s.prefs.back_on;
            let want_on = match value {
                PowerAction::On => true,
                PowerAction::Off => false,
                PowerAction::Toggle => !currently_on,
            };
            if want_on && currently_on {
                return Ok(s.snapshot());
            }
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
            let dev = s
                .config
                .devices
                .iter()
                .find(|d| d.id == id || d.name == id)
                .ok_or_else(|| anyhow!("Unknown light"))?;
            let mut config = s.config.clone();
            config.active_device = Some(dev.id.clone());
            save_config(&config)?;
            s.activate(config);
        }
        IpcCommand::SaveScene { name } => {
            ensure!(
                !s.adopt_device_state,
                "Wait for the light to connect before saving a scene"
            );
            let id = s
                .config
                .active()
                .ok_or_else(|| anyhow!("Pair a light first"))?
                .id
                .clone();
            let name = name.trim();
            ensure!(
                !name.is_empty()
                    && name.chars().count() <= 40
                    && !name.chars().any(char::is_control),
                "Use a scene name of 1–40 characters"
            );
            let mut book = s.book.clone();
            book.scenes
                .entry(id)
                .or_default()
                .insert(name.to_string(), s.prefs.clone());
            book.save()?;
            s.book = book;
        }
        IpcCommand::ApplyScene { name } => {
            s.prefs = s
                .config
                .active()
                .and_then(|d| s.book.scenes.get(&d.id))
                .and_then(|m| m.get(&name))
                .ok_or_else(|| anyhow!("Unknown scene"))?
                .clone();
            s.dirty_desk = true;
            s.dirty_back = true;
            save_p = true;
        }
        IpcCommand::RetryInput => {
            s.retry_input = true;
            s.input_error.clear();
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
            ensure!(
                local_key.len() == 16 && !id.trim().is_empty(),
                "Invalid device ID or key length"
            );
            let mut config = s.config.clone();
            config.upsert_device(DeviceConfig {
                id: id.clone(),
                name,
                ip,
                mac,
                local_key,
                version: version.unwrap_or(TuyaVersion::V33),
                profile: profile.unwrap_or(DeviceProfile::DualLightBar),
            });
            config.active_device = Some(id);
            save_config(&config)?;
            s.activate(config);
        }
        IpcCommand::Status
        | IpcCommand::QrStart { .. }
        | IpcCommand::QrCancel
        | IpcCommand::PairDevice { .. } => unreachable!(),
    }

    if save_p {
        if let Some(dev) = s.config.active() {
            match dev.profile {
                DeviceProfile::RgbStrip => s.prefs.desk_on = false,
                DeviceProfile::RgbcwBulb if s.prefs.desk_on && s.prefs.back_on => {
                    if desk_command || !previous.desk_on {
                        s.prefs.back_on = false;
                    } else {
                        s.prefs.desk_on = false;
                    }
                }
                _ => {}
            }
        }
        if let Err(e) = s.save_preferences() {
            s.prefs = previous;
            (s.dirty_desk, s.dirty_back) = pending;
            return Err(e);
        }
        s.adopt_device_state = false;
    }
    s.revision += 1;
    if s.dirty_back || s.dirty_desk {
        s.power_pending = true;
    }
    if !s.prefs.back_on || s.prefs.mode == BacklightMode::Color {
        s.live_hex = s.preview_hex();
    }
    let snap = s.snapshot();
    let _ = save_json_atomic(&state_path(), &snap);
    drop(s);
    wake.notify_one();
    Ok(snap)
}

fn start_qr_background(
    user_code: String,
    shared: Arc<Mutex<SharedState>>,
    wake: Arc<Notify>,
    qr_task: &Arc<Mutex<Option<JoinHandle<()>>>>,
) -> Result<()> {
    let mut task = qr_task.lock().unwrap();
    let generation = {
        let mut s = shared.lock().unwrap();
        ensure!(
            matches!(s.setup_state.as_str(), "idle" | "done" | "error"),
            "Pairing is already in progress. Finish or cancel the current session first."
        );
        s.pairing_generation += 1;
        s.setup_state = "starting".into();
        s.setup_message = "Requesting QR code from Tuya…".into();
        s.qr_path.clear();
        s.pending_devices.clear();
        let _ = std::fs::remove_file(qr_png_path());
        s.publish();
        s.pairing_generation
    };
    *task = Some(tokio::spawn(async move {
        if let Err(e) = discover_candidates(&shared, generation, &user_code).await {
            let mut s = shared.lock().unwrap();
            if s.pairing_generation == generation {
                s.setup_state = "error".into();
                s.setup_message = e.to_string();
                s.qr_path.clear();
                let _ = std::fs::remove_file(qr_png_path());
                s.publish();
            }
        }
        wake.notify_one();
    }));
    Ok(())
}

async fn discover_candidates(
    shared: &Mutex<SharedState>,
    generation: u64,
    user_code: &str,
) -> Result<()> {
    let client = SharingClient::new()?;
    let session = client.start_qr_login(user_code).await?;
    {
        let mut s = shared.lock().unwrap();
        ensure!(s.pairing_generation == generation, "Pairing canceled");
        let path = qr_png_path();
        SharingClient::render_qr_png(&session.qr_uri, &path)?;
        s.qr_path = path.display().to_string();
        s.setup_state = "waiting_scan".into();
        s.setup_message = "Scan the code in your mobile app under Me → Scan.".into();
        s.publish();
    }
    let tokens = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if let Ok(Some(tokens)) = client.poll_qr_login(&session).await {
                break tokens;
            }
        }
    })
    .await
    .map_err(|_| anyhow!("QR code expired. Generate a new code to try again."))?;
    {
        let mut s = shared.lock().unwrap();
        ensure!(s.pairing_generation == generation, "Pairing canceled");
        s.setup_state = "discovering".into();
        s.setup_message = "Finding devices on your account and local network…".into();
        s.qr_path.clear();
        let _ = std::fs::remove_file(qr_png_path());
        s.publish();
    }
    let (cloud, lan) = tokio::join!(
        client.fetch_devices(&tokens),
        discover_lan(Duration::from_secs(4))
    );
    let candidates: Vec<_> = cloud?
        .into_iter()
        .map(|dev| {
            let suggested_ip = lan
                .iter()
                .find(|l| l.id == dev.id)
                .map(|l| l.ip.clone())
                .unwrap_or_default();
            PairCandidate {
                summary: PendingCloudDevice {
                    id: dev.id,
                    name: dev.name,
                    suggested_ip,
                },
                local_key: dev.local_key,
            }
        })
        .collect();
    ensure!(
        !candidates.is_empty(),
        "No locally controllable devices found in this account"
    );
    let mut s = shared.lock().unwrap();
    ensure!(s.pairing_generation == generation, "Pairing canceled");
    s.pending_devices = candidates;
    s.setup_state = "choose_device".into();
    s.setup_message = "Choose the light to pair and confirm its type and LAN address.".into();
    s.publish();
    Ok(())
}

fn pair_candidate(
    shared: &Arc<Mutex<SharedState>>,
    wake: &Arc<Notify>,
    qr_task: &Mutex<Option<JoinHandle<()>>>,
    id: &str,
    ip: &str,
    profile: DeviceProfile,
) -> Result<DaemonState> {
    let mut task = qr_task.lock().unwrap();
    let mut s = shared.lock().unwrap();
    ensure!(
        s.setup_state == "choose_device",
        "No light is ready to pair"
    );
    let ip: std::net::Ipv4Addr = ip
        .trim()
        .parse()
        .map_err(|_| anyhow!("Enter a valid LAN IPv4 address"))?;
    let candidate = s
        .pending_devices
        .iter()
        .find(|p| p.summary.id == id)
        .ok_or_else(|| anyhow!("Choose a light from the current list"))?;
    let mut device = DeviceConfig {
        id: id.to_string(),
        name: candidate.summary.name.clone(),
        ip: ip.to_string(),
        local_key: candidate.local_key.clone(),
        mac: None,
        version: TuyaVersion::V33,
        profile,
    };
    let generation = s.pairing_generation;
    s.setup_state = "verifying".into();
    s.setup_message = format!("Connecting to {}…", device.name);
    s.publish();
    let snapshot = s.snapshot();
    drop(s);
    let shared = Arc::clone(shared);
    let wake = Arc::clone(wake);
    *task = Some(tokio::spawn(async move {
        let result = detect_version(&device.id, &device.ip, &device.local_key).await;
        let mut s = shared.lock().unwrap();
        if s.pairing_generation != generation {
            return;
        }
        let saved = result.and_then(|(version, dps)| {
            ensure!(
                dps.contains_key("20") && dps.contains_key("24"),
                "Device does not report the supported light controls"
            );
            device.version = version;
            let mut config = s.config.clone();
            config.active_device = Some(device.id.clone());
            config.upsert_device(device.clone());
            save_config(&config)?;
            s.activate(config);
            Ok(())
        });
        s.setup_state = "choose_device".into();
        match saved {
            Ok(()) => {
                s.pending_devices.retain(|p| p.summary.id != device.id);
                if s.pending_devices.is_empty() {
                    s.setup_state = "done".into();
                }
                s.setup_message = format!("Paired {}.", device.name);
            }
            Err(e) => {
                s.setup_message = format!(
                    "Could not pair {}. Check the address and try again. {e}",
                    device.name
                );
            }
        }
        s.publish();
        wake.notify_one();
    }));
    Ok(snapshot)
}

// The lamp closes a quiet LAN session after about 30 seconds.
const IDLE_STATUS_INTERVAL: Duration = Duration::from_secs(8);

struct HardwareDriver {
    last_io: Instant,
    client: TuyaClient,
    profile: DeviceProfile,
    last_sent_hsv: Option<Hsv>,
}

impl HardwareDriver {
    async fn connect(dev: &DeviceConfig) -> Result<(Self, DpsMap)> {
        let mut client = TuyaClient::new(&dev.id, &dev.ip, &dev.local_key, dev.version)?;
        let observed = client.status().await?;
        Ok((
            Self {
                last_io: Instant::now(),
                client,
                profile: dev.profile,
                last_sent_hsv: None,
            },
            observed,
        ))
    }

    async fn write(&mut self, entries: &[(&str, Value)]) -> Result<()> {
        self.client.set_dps(&dps_from(entries), false).await?;
        self.last_io = Instant::now();
        Ok(())
    }

    fn time_until_status(&self) -> Duration {
        IDLE_STATUS_INTERVAL.saturating_sub(self.last_io.elapsed())
    }

    async fn check_idle_session(&mut self) -> Result<()> {
        if self.time_until_status().is_zero() {
            tokio::time::timeout(Duration::from_secs(2), self.client.status())
                .await
                .map_err(|_| anyhow!("Idle lamp status timed out"))??;
            self.last_io = Instant::now();
        }
        Ok(())
    }

    async fn sync_switches(
        &mut self,
        prefs: &Prefs,
        desk_dirty: bool,
        back_dirty: bool,
    ) -> Result<()> {
        let desk = self.profile.has_desk_light() && prefs.desk_on;
        let back = prefs.back_on;
        let dual = self.profile.is_dual_zone();
        let white = [
            ("20", json!(true)),
            ("21", json!("white")),
            ("22", json!((prefs.desk_brightness * 10.0).round() as u32)),
            ("23", json!((prefs.desk_temp * 10.0).round() as u32)),
        ];
        let colour = [
            ("20", json!(true)),
            ("21", json!("colour")),
            (
                "24",
                json!(encode_dp24(Hsv::new(
                    prefs.hue,
                    prefs.saturation / 100.0,
                    prefs.brightness / 100.0
                ))),
            ),
        ];
        // On the dual-zone bar DP20 is shared. Park it in colour before powering
        // down, or the next rear-only wake can also light the front LEDs.
        if !desk && (!back || (dual && desk_dirty)) {
            if dual {
                self.write(&[("21", json!("colour"))]).await?;
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            self.write(&[("20", json!(false))]).await?;
            if back {
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
        }
        if desk {
            if dual && !back && back_dirty {
                self.write(&[("21", json!("colour")), ("24", json!("000000000000"))])
                    .await?;
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            if desk_dirty || !back {
                self.write(&white).await?;
                if back {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            }
        }
        if back && (back_dirty || desk_dirty) {
            self.write(&colour).await?;
        }
        self.last_sent_hsv = None;
        Ok(())
    }

    async fn stream(&mut self, hsv: Hsv, mode: StreamMode) -> Result<()> {
        if self.last_sent_hsv.is_some_and(|last| {
            hue_delta_deg(hsv.h, last.h) < 1.8
                && (hsv.s - last.s).abs() < 0.018
                && (hsv.v - last.v).abs() < 0.018
        }) {
            return Ok(());
        }
        let dps = match mode {
            StreamMode::Dp24 => dps_from(&[("24", json!(encode_dp24(hsv)))]),
            StreamMode::Direct | StreamMode::Gradient => {
                dps_from(&[("28", json!(encode_dp28(hsv, mode == StreamMode::Gradient)))])
            }
        };
        self.client.set_dps(&dps, true).await?;
        self.last_io = Instant::now();
        self.last_sent_hsv = Some(hsv);
        Ok(())
    }
}

// A new device has no saved intent. Seed it from its reported mode and levels.
// Dual-zone firmware exposes only its last work mode. The subsequent full write
// establishes both zone switches before clearing the pending indication.
fn observed_preferences(dps: &DpsMap, profile: DeviceProfile) -> Result<Prefs> {
    let on = dps
        .get("20")
        .and_then(Value::as_bool)
        .ok_or_else(|| anyhow!("Light did not report its power state"))?;
    let white = profile.has_desk_light() && dps.get("21").and_then(Value::as_str) == Some("white");
    let mut prefs = Prefs {
        desk_on: on && white,
        back_on: on && !white,
        mode: BacklightMode::Color,
        ..Prefs::default()
    };
    if let Some(n) = dps.get("22").and_then(Value::as_u64) {
        prefs.desk_brightness = (n as f32 / 10.0).clamp(1.0, 100.0);
    }
    if let Some(n) = dps.get("23").and_then(Value::as_u64) {
        prefs.desk_temp = (n as f32 / 10.0).clamp(0.0, 100.0);
    }
    if let Some(hex) = dps.get("24").and_then(Value::as_str)
        && hex.len() == 12
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let level = |range| f32::from(u16::from_str_radix(&hex[range], 16).unwrap());
        prefs.hue = level(0..4) % 360.0;
        prefs.saturation = (level(4..8) / 10.0).min(100.0);
        prefs.brightness = (level(8..12) / 10.0).clamp(2.0, 100.0);
    }
    prefs.last_desk_on = white;
    prefs.last_back_on = !white;
    Ok(prefs)
}

async fn pause(wake: &Notify, delay: Duration) {
    tokio::select! { () = wake.notified() => {}, () = tokio::time::sleep(delay) => {} }
}

async fn capture_frame(
    tx: &mpsc::Sender<CaptureRequest>,
    output: Option<String>,
    reset: bool,
) -> Result<(RgbGrid, String)> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    tx.send(CaptureRequest {
        reset,
        output,
        reply,
    })
    .await
    .map_err(|_| anyhow!("Capture worker stopped"))?;
    rx.await.map_err(|_| anyhow!("Capture worker stopped"))?
}

fn input_status(shared: &Mutex<SharedState>, revision: u64, message: String) {
    let mut s = shared.lock().unwrap();
    if s.revision == revision && s.input_error != message {
        s.input_error = message;
        s.publish();
    }
}

async fn control_loop(
    shared: Arc<Mutex<SharedState>>,
    wake: Arc<Notify>,
    cap_tx: mpsc::Sender<CaptureRequest>,
) {
    let mut hardware: Option<HardwareDriver> = None;
    let mut smoother = ColorSmoother::new(0.35);
    let mut music = MusicAnalyzer::new();
    let mut audio_stream: Option<AudioMonitorStream> = None;
    let mut last_mode = None;
    let mut phase = 0.0;
    let mut last_tick = Instant::now();
    let mut last_publish = None;
    let mut reset_capture = false;

    loop {
        let (device, mut prefs, desk_dirty, back_dirty, revision, retry, reload) = {
            let mut s = shared.lock().unwrap();
            (
                s.config.active().cloned(),
                s.prefs.clone(),
                std::mem::take(&mut s.dirty_desk),
                std::mem::take(&mut s.dirty_back),
                s.revision,
                std::mem::take(&mut s.retry_input),
                std::mem::take(&mut s.reload_device),
            )
        };
        let Some(dev) = device else {
            wake.notified().await;
            continue;
        };
        reset_capture |= retry;
        if reload {
            hardware = None;
        }
        let connecting = hardware.is_none();
        let sync = async {
            if connecting {
                let (driver, dps) = HardwareDriver::connect(&dev).await?;
                hardware = Some(driver);
                let mut s = shared.lock().unwrap();
                if s.revision != revision {
                    return Ok(());
                }
                if s.adopt_device_state {
                    prefs = observed_preferences(&dps, dev.profile)?;
                    s.prefs = prefs.clone();
                    s.save_preferences()?;
                    s.adopt_device_state = false;
                }
            }
            let hw = hardware.as_mut().expect("connected");
            if connecting || desk_dirty || back_dirty {
                hw.sync_switches(&prefs, desk_dirty || connecting, back_dirty || connecting)
                    .await?;
            } else {
                hw.check_idle_session().await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        {
            let mut s = shared.lock().unwrap();
            if s.revision != revision {
                // A newer intent arrived while we were accessing the lamp. A full
                // sync on the next pass also covers a partially applied transition.
                s.dirty_desk |= desk_dirty || connecting;
                s.dirty_back |= back_dirty || connecting;
                if connecting || sync.is_err() {
                    hardware = None;
                }
                continue;
            }
            if let Err(ref e) = sync {
                hardware = None;
                s.connected = false;
                s.power_pending = true;
                s.error = format!("{}: {e}", dev.name);
                s.publish();
            } else if connecting || desk_dirty || back_dirty {
                s.connected = true;
                s.power_pending = false;
                s.error.clear();
                s.live_hex = s.preview_hex();
                s.publish();
            }
        }
        let Some(hw) = hardware.as_mut() else {
            audio_stream = None;
            pause(&wake, Duration::from_secs(2)).await;
            continue;
        };
        let mode = prefs.back_on.then_some(prefs.mode);
        if last_mode != mode || retry || reload {
            audio_stream = None;
            smoother.reset();
            hw.last_sent_hsv = None;
            last_mode = mode;
            input_status(&shared, revision, String::new());
        }
        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f32().clamp(0.01, 0.5);
        last_tick = now;
        let (hsv, wait) = match mode {
            None | Some(BacklightMode::Color) => {
                pause(&wake, hw.time_until_status()).await;
                continue;
            }
            Some(BacklightMode::Movie) => {
                let target = resolve_monitor(&prefs.monitor, &shared.lock().unwrap().monitors);
                let result = tokio::select! {
                    biased;
                    () = wake.notified() => continue,
                    res = tokio::time::timeout(Duration::from_secs(2), capture_frame(&cap_tx, target.clone(), reset_capture)) =>
                        res.unwrap_or_else(|_| Err(anyhow!("Timed out waiting for a screen frame"))),
                };
                reset_capture = false;
                let (grid, backend) = match result {
                    Ok(frame) => frame,
                    Err(e) => {
                        input_status(
                            &shared,
                            revision,
                            format!("Screen capture unavailable: {e}"),
                        );
                        pause(&wake, Duration::from_secs(1)).await;
                        continue;
                    }
                };
                {
                    let mut s = shared.lock().unwrap();
                    if s.revision != revision {
                        continue;
                    }
                    s.capture_backend = backend;
                    s.active_monitor = target.unwrap_or_else(|| "all".into());
                }
                smoother.set_smoothing(prefs.smoothing);
                let max = (prefs.brightness / 100.0).clamp(0.02, 1.0);
                let min = (prefs.min_brightness / 100.0).clamp(0.02, max);
                let hsv = extract_movie_hsv(&grid, prefs.region, prefs.movie_sat, min, max);
                (smoother.update(hsv), Duration::from_millis(83))
            }
            Some(BacklightMode::Music) => {
                let read = async {
                    if audio_stream.is_none() {
                        audio_stream = Some(AudioMonitorStream::start().await?);
                    }
                    let samples = audio_stream
                        .as_mut()
                        .expect("audio started")
                        .read_samples()
                        .await?;
                    Ok::<_, anyhow::Error>(music.process_frame(
                        samples,
                        dt,
                        prefs.music_sensitivity,
                        prefs.brightness / 100.0,
                    ))
                };
                let result = tokio::select! {
                    biased;
                    () = wake.notified() => { audio_stream = None; continue; },
                    res = tokio::time::timeout(Duration::from_secs(3), read) =>
                        res.unwrap_or_else(|_| Err(anyhow!("Timed out waiting for audio"))),
                };
                match result {
                    Ok(hsv) => (hsv, Duration::ZERO),
                    Err(e) => {
                        audio_stream = None;
                        input_status(&shared, revision, format!("Audio unavailable: {e}"));
                        pause(&wake, Duration::from_secs(1)).await;
                        continue;
                    }
                }
            }
            Some(effect) => {
                phase += dt * prefs.speed;
                let (hsv, millis) = evaluate_effect(effect, phase, prefs.brightness / 100.0);
                (hsv, Duration::from_millis(millis))
            }
        };
        if shared.lock().unwrap().revision != revision {
            continue;
        }
        input_status(&shared, revision, String::new());
        if let Err(e) = hw.stream(hsv, prefs.tuya_mode).await {
            hardware = None;
            let mut s = shared.lock().unwrap();
            if s.revision == revision {
                s.connected = false;
                s.power_pending = true;
                s.error = e.to_string();
                s.publish();
            }
            continue;
        }
        if last_publish.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(200)) {
            let mut s = shared.lock().unwrap();
            if s.revision == revision {
                s.live_hex = hsv.to_preview_hex();
                s.publish();
            }
            last_publish = Some(now);
        }
        pause(&wake, wait.saturating_sub(now.elapsed())).await;
    }
}

fn dps_from(entries: &[(&str, Value)]) -> DpsMap {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}
