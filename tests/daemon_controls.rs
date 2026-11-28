//! Exercise the shipped CLI, Unix socket, and hardware control loop together.
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use omarchy_luma::tuya::protocol::{aes128_ecb_decrypt, aes128_ecb_encrypt};
use serde_json::{Value, json};
use uuid::Uuid;

const KEY: &[u8; 16] = b"test-key-fixture";
type Levels = BTreeMap<String, Value>;

struct Lamp {
    ip: Ipv4Addr,
    levels: Arc<Mutex<Levels>>,
    reject: Arc<AtomicBool>,
    requests: mpsc::Receiver<(u16, u32)>,
    offline: Arc<AtomicBool>,
}

impl Lamp {
    fn new(on: bool) -> Self {
        let tag = *Uuid::new_v4().as_bytes();
        let ip = Ipv4Addr::new(127, tag[0], tag[1], tag[2]);
        let listener = TcpListener::bind((ip, 6668)).unwrap();
        let levels: Levels = serde_json::from_value(
            json!({"20":on,"21":"white","22":680,"23":310,"24":"00b403e80320"}),
        )
        .unwrap();
        let levels = Arc::new(Mutex::new(levels));
        let reject = Arc::new(AtomicBool::new(false));
        let offline = Arc::new(AtomicBool::new(false));
        let offline_flag = offline.clone();
        let (events, requests) = mpsc::channel();
        let rejection = reject.clone();
        let device = levels.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let device = device.clone();
                let rejection = rejection.clone();
                let events = events.clone();
                let offline = offline_flag.clone();
                thread::spawn(move || serve_lamp(stream, &device, &rejection, &events, &offline));
            }
        });
        Self {
            ip,
            levels,
            reject,
            requests,
            offline,
        }
    }
}

fn serve_lamp(
    mut stream: TcpStream,
    levels: &Mutex<Levels>,
    reject: &AtomicBool,
    events: &mpsc::Sender<(u16, u32)>,
    offline: &AtomicBool,
) {
    let port = stream.peer_addr().unwrap().port();
    let mut header = [0; 16];
    while stream.read_exact(&mut header).is_ok() {
        let cmd = u32::from_be_bytes(header[8..12].try_into().unwrap());
        let length = u32::from_be_bytes(header[12..].try_into().unwrap()) as usize;
        let mut body = vec![0; length];
        if stream.read_exact(&mut body).is_err() {
            return;
        }
        let _ = events.send((port, cmd));
        if offline.load(Ordering::Relaxed) {
            return;
        }
        let rejected = cmd == 7 && reject.load(Ordering::Relaxed);
        let payload = match cmd {
            7 if rejected => Vec::new(),
            10 => aes128_ecb_encrypt(
                KEY,
                &serde_json::to_vec(&json!({"dps": *levels.lock().unwrap()})).unwrap(),
            )
            .unwrap(),
            7 => {
                let clear = aes128_ecb_decrypt(KEY, &body[15..length - 8]).unwrap();
                let request: Value = serde_json::from_slice(&clear).unwrap();
                levels
                    .lock()
                    .unwrap()
                    .extend(serde_json::from_value::<Levels>(request["dps"].clone()).unwrap());
                Vec::new()
            }
            _ => return,
        };
        header[12..].copy_from_slice(&((payload.len() + 12) as u32).to_be_bytes());
        let mut reply = header.to_vec();
        reply.extend(u32::from(rejected).to_be_bytes());
        reply.extend(payload);
        reply.extend(crc32fast::hash(&reply).to_be_bytes());
        reply.extend(0xaa55u32.to_be_bytes());
        if stream.write_all(&reply).is_err() {
            return;
        }
    }
}

struct Sandbox {
    root: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("luma-test-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("config/luma")).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        Self { root, daemon: None }
    }

    fn stub(&self, name: &str, script: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_luma"));
        cmd.env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_RUNTIME_DIR", &self.root)
            .env("WAYLAND_DISPLAY", "no-display")
            .env("TOKIO_WORKER_THREADS", "2")
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.root.display()));
        cmd
    }

    fn start(&mut self) {
        self.daemon = Some(
            self.cli()
                .arg("daemon")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        eventually(|| self.root.join("luma.sock").exists());
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.cli().arg("--json").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.root.join("luma-state.json")).unwrap()).unwrap()
    }

    fn settled(&self) -> Value {
        eventually(|| self.state()["connected"] == true && self.state()["power_pending"] == false);
        self.state()
    }

    fn stop(&mut self) {
        if let Some(mut p) = self.daemon.take() {
            let _ = p.kill();
            let _ = p.wait();
        }
        let _ = fs::remove_file(self.root.join("luma.sock"));
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.stop();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for fixture");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn power_scenes_selection_and_stalled_inputs() {
    let a = Lamp::new(false);
    let b = Lamp::new(true);
    let mut box_ = Sandbox::new();
    box_.stub("hyprctl", "echo '[]'");
    box_.stub(
        "grim",
        r#"touch "$XDG_RUNTIME_DIR/capturing"
while ! test -e "$XDG_RUNTIME_DIR/release"; do sleep .05; done
printf 'P6\n1 1\n255\nabc'"#,
    );
    box_.stub("pactl", "exit 1");
    box_.start();
    let add = |sandbox: &Sandbox, id: &str, ip: Ipv4Addr| {
        sandbox.run(&[
            "add-device",
            "--id",
            id,
            "--name",
            id,
            "--ip",
            &ip.to_string(),
            "--local-key",
            "test-key-fixture",
        ])
    };
    add(&box_, "front", a.ip);
    assert_eq!(box_.settled()["power"], false);
    box_.run(&["desk", "on", "-b", "73", "-t", "28"]);
    box_.settled();
    box_.run(&["on"]);
    assert_eq!(box_.settled()["back_on"], false);
    box_.run(&["save-scene", "Work"]);
    box_.run(&["off"]);
    box_.settled();
    assert_eq!(a.levels.lock().unwrap()["20"], false);
    add(&box_, "rear", b.ip);
    let state = box_.settled();
    assert_eq!(state["desk_on"], true);
    assert_eq!(state["desk_brightness"], 68.0);
    assert_eq!(state["scenes"], json!([]));
    box_.run(&["select-device", "front"]);
    assert_eq!(box_.settled()["power"], false);
    box_.run(&["apply-scene", "Work"]);
    let state = box_.settled();
    assert_eq!(state["back_on"], false);
    assert_eq!(state["desk_brightness"], 73.0);
    assert_eq!(a.levels.lock().unwrap()["22"], 730);
    box_.run(&["movie"]);
    eventually(|| box_.root.join("capturing").exists());
    let off = box_.run(&["off"]);
    assert_eq!(off["power_pending"], true);
    let started = Instant::now();
    box_.settled();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "Off waited for capture"
    );
    assert_eq!(a.levels.lock().unwrap()["20"], false);
    box_.run(&["movie"]);
    eventually(|| {
        box_.state()["input_error"]
            .as_str()
            .unwrap()
            .contains("capture")
    });
    fs::write(box_.root.join("release"), "").unwrap();
    box_.run(&["retry-input"]);
    eventually(|| box_.state()["input_error"] == "" && a.levels.lock().unwrap().contains_key("28"));
    box_.run(&["music"]);
    eventually(|| {
        box_.state()["input_error"]
            .as_str()
            .unwrap()
            .contains("Audio")
    });
    assert_eq!(box_.state()["connected"], true);
    box_.stub("pactl", "echo fixture");
    box_.stub(
        "parec",
        "while dd if=/dev/zero bs=2048 count=1 status=none; do sleep .04; done",
    );
    a.levels.lock().unwrap().remove("28");
    box_.run(&["retry-input"]);
    eventually(|| box_.state()["input_error"] == "" && a.levels.lock().unwrap().contains_key("28"));
    box_.run(&["apply-scene", "Work"]);
    box_.settled();
    eventually(|| box_.state()["input_error"] == "");
    box_.stop();
    box_.start();
    assert_eq!(box_.settled()["scenes"], json!(["Work"]));
    assert_eq!(box_.state()["desk_brightness"], 73.0);
    assert!(!box_.state().to_string().contains("test-key-fixture"));
}

#[test]
fn existing_install_migrates_legacy_preferences_to_its_active_lamp() {
    let lamp = Lamp::new(false);
    let mut sandbox = Sandbox::new();
    let dir = sandbox.root.join("config/luma");
    fs::write(dir.join("config.toml"),format!("active_device='legacy'\n[[devices]]\nid='legacy'\nname='Desk'\nip='{}'\nlocal_key='test-key-fixture'\n",lamp.ip)).unwrap();
    fs::write(
        dir.join("prefs.toml"),
        "desk_on=true\nback_on=false\ndesk_brightness=47\n",
    )
    .unwrap();
    sandbox.stub("hyprctl", "echo '[]'");
    sandbox.start();
    assert_eq!(sandbox.settled()["desk_brightness"], 47.0);
    assert_eq!(lamp.levels.lock().unwrap()["22"], 470);
    assert!(
        fs::read_to_string(dir.join("prefs.toml"))
            .unwrap()
            .contains("[devices.legacy]")
    );
}

#[test]
fn rejected_controls_stay_pending_and_single_zone_profiles_match_the_lamp() {
    let lamp = Lamp::new(true);
    let mut sandbox = Sandbox::new();
    sandbox.stub("hyprctl", "sleep 5");
    sandbox.start();
    let ip = lamp.ip.to_string();
    for profile in ["rgbcw-bulb", "rgb-strip"] {
        sandbox.run(&[
            "add-device",
            "--id",
            profile,
            "--name",
            profile,
            "--ip",
            &ip,
            "--profile",
            profile,
            "--local-key",
            "test-key-fixture",
        ]);
        sandbox.settled();
        sandbox.run(&["color", "cyan"]);
        let state = sandbox.settled();
        assert_eq!(state["desk_on"], false);
        assert_eq!(state["back_on"], true);
        if profile == "rgbcw-bulb" {
            sandbox.run(&["desk", "on"]);
            assert_eq!(sandbox.settled()["back_on"], false);
            assert_eq!(lamp.levels.lock().unwrap()["21"], "white");
        }
    }
    for mode in ["aurora", "fire", "ocean", "prism"] {
        lamp.levels.lock().unwrap().remove("28");
        sandbox.run(&[mode]);
        eventually(|| {
            sandbox.state()["mode"] == mode && lamp.levels.lock().unwrap().contains_key("28")
        });
    }
    lamp.reject.store(true, Ordering::Relaxed);
    sandbox.run(&["off"]);
    eventually(|| {
        sandbox.state()["error"]
            .as_str()
            .unwrap()
            .contains("rejected control")
    });
    assert_eq!(sandbox.state()["power_pending"], true);
    assert_eq!(lamp.levels.lock().unwrap()["20"], true);
    lamp.reject.store(false, Ordering::Relaxed);
    sandbox.run(&["reconnect"]);
    assert_eq!(sandbox.settled()["power"], false);
    assert_eq!(lamp.levels.lock().unwrap()["20"], false);
}

#[test]
fn idle_lamp_is_polled_without_writes_and_recovers_after_disconnect() {
    let lamp = Lamp::new(false);
    let mut sandbox = Sandbox::new();
    sandbox.stub("hyprctl", "echo '[]'");
    sandbox.start();
    sandbox.run(&[
        "add-device",
        "--id",
        "idle",
        "--name",
        "idle",
        "--ip",
        &lamp.ip.to_string(),
        "--local-key",
        "test-key-fixture",
    ]);
    assert_eq!(sandbox.settled()["power"], false);
    let (port, last_cmd) = lamp.requests.try_iter().last().unwrap();
    assert_eq!(last_cmd, 7);
    // No power command or input activity is needed to keep this session live.
    assert_eq!(
        lamp.requests.recv_timeout(Duration::from_secs(12)).unwrap(),
        (port, 10)
    );
    assert_eq!(lamp.levels.lock().unwrap()["20"], false);

    lamp.offline.store(true, Ordering::Relaxed);
    assert_eq!(
        lamp.requests.recv_timeout(Duration::from_secs(12)).unwrap(),
        (port, 10)
    );
    eventually(|| {
        sandbox.state()["connected"] == false && sandbox.state()["power_pending"] == true
    });
    lamp.offline.store(false, Ordering::Relaxed);
    assert_eq!(sandbox.settled()["power"], false);
    let (new_port, cmd) = lamp.requests.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_ne!(new_port, port);
    assert_eq!(cmd, 10);
    assert_eq!(lamp.levels.lock().unwrap()["20"], false);
}

#[test]
fn steady_movie_input_keeps_its_stream_connection() {
    let lamp = Lamp::new(false);
    let mut sandbox = Sandbox::new();
    sandbox.stub("hyprctl", "echo '[]'");
    sandbox.stub("grim", r"printf 'P6\n1 1\n255\nabc'");
    sandbox.start();
    sandbox.run(&[
        "add-device",
        "--id",
        "movie",
        "--name",
        "movie",
        "--ip",
        &lamp.ip.to_string(),
        "--local-key",
        "test-key-fixture",
    ]);
    sandbox.settled();
    sandbox.run(&["movie"]);
    eventually(|| lamp.levels.lock().unwrap().contains_key("28"));
    let (port, _) = lamp.requests.try_iter().last().unwrap();
    let deadline = Instant::now() + Duration::from_secs(14);
    loop {
        let (peer, cmd) = lamp
            .requests
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        assert_eq!(peer, port);
        if cmd == 10 {
            break;
        }
    }
    assert_eq!(sandbox.state()["back_on"], true);
    assert_eq!(sandbox.state()["input_error"], "");
}
