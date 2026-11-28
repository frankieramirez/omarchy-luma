# Luma (`omarchy-luma`)

**Native Rust smart-light ambilight, FFT audio-reactive controller, and Omarchy shell bar plugin** for Tuya / Smart Life / Colorpanda Wi-Fi lights.

Zero Python virtualenvs, zero cloud latency, < 5 MB RAM, and < 1% CPU.

![Luma Omarchy Bar Widget](preview.png)

## Features

- **Native Wayland Movie Ambilight (`zwlr_screencopy_manager_v1`)**
  - Captures monitor frames directly over Wayland shared memory (`memfd` + reused `wl_shm_pool`) with zero subprocess spawning per frame (transparently falls back to `grim` on compositors without `wlr-screencopy`).
  - **Cinema-grade color extractor:** rejects 2.39:1 black letterbox bars, votes into a circular 36-bin chroma-weighted hue histogram (preventing contrasting colors from averaging into muddy gray), and applies polar-space EMA temporal smoothing across the 0°/360° red seam.
  - Multi-monitor support (`Focused`, individual Wayland outputs like `HDMI-A-1` / `DP-1`, or `All`) and sample region selection (`Full`, `Top`, `Center`).
- **Real-Time FFT Music Sync**
  - Captures desktop output via PipeWire/PulseAudio monitor (`parec`) and runs a Hann-windowed 1024-point Radix-2 FFT (`rustfft`).
  - Separates sub-bass, mid, and treble bands with half-wave rectified spectral-flux beat detection and adaptive automatic gain control.
- **Independent Dual-Light Control (Monitor Light Bars)**
  - Cleanly controls both the **front white Desk Light** (brightness + 2700K–6500K temperature) and **rear RGB Backlight** independently on dual-zone Tuya bars like the Colorpanda FSKU002, while also supporting standard RGBCW smart bulbs and RGB strips.
- **Procedural Ambient Shaders**
  - Built-in continuous-time **Aurora**, **Fireplace**, **Ocean**, and **Prism** modes with adjustable speed and brightness.
- **Pure-Rust Tuya LAN Protocol (`v3.3`, `v3.4`, `v3.5`) & QR Pairing**
  - Implements Tuya `0x55AA` (AES-128-ECB + CRC32 / HMAC-SHA256) and `0x6699` (AES-128-GCM) framing, 3-way session key negotiation, UDP 6666/6667/7000 LAN discovery, and Tuya Device Sharing QR-code pairing—no Tuya IoT Developer Portal account required.
- **First-Class Omarchy Bar Widget**
  - Native Quickshell QML panel (`Panel.qml`) wearing every Omarchy theme live, with in-panel QR onboarding, multi-device switching, interactive rainbow Hue bar, quick swatches, right-click power toggle, and scroll-wheel brightness control.

## Architecture

```mermaid
flowchart LR
    QML["Omarchy Bar Widget (Panel.qml)"] -- "Unix Socket JSON-RPC" --> Daemon["luma daemon (Tokio)"]
    CLI["luma CLI"] -- "Unix Socket JSON-RPC" --> Daemon
    Daemon -- "Atomic JSON State" --> FileView["$XDG_RUNTIME_DIR/luma-state.json"]
    FileView -. "FileView watch" .-> QML
    WL["Wayland wlr-screencopy\n(reused memfd SHM)"] --> Color["36-Bin Chroma Extractor\n+ Polar EMA Smoother"]
    Color --> Daemon
    PW["PipeWire Monitor"] --> FFT["1024-pt Radix-2 FFT\nSpectral Flux Beat Detector"]
    FFT --> Daemon
    Daemon -- "Persistent TCP :6668\nAES-ECB/GCM (v3.3/3.4/3.5)" --> Light["Tuya / Smart Life / Colorpanda Light"]
```

## Quick Install (Omarchy)

### 1. Install the `luma` binary & background service

```bash
curl -fsSL https://raw.githubusercontent.com/frankieramirez/omarchy-luma/main/packaging/install.sh | bash
```

Or build from source:

```bash
git clone https://github.com/frankieramirez/omarchy-luma.git
cd omarchy-luma
./packaging/install.sh
```

Or install via Arch `PKGBUILD`:

```bash
cd packaging && makepkg -si
systemctl --user enable --now luma.service
```

### 2. Add the Omarchy bar widget

```bash
omarchy plugin add https://github.com/frankieramirez/omarchy-luma.git --enable
```

### 3. Pair your light (no Tuya Developer account needed)

Click the **Luma** bulb icon in your Omarchy bar (or run `luma setup` in a terminal):
1. In your **Smart Life**, **Tuya Smart**, or **Colorpanda** mobile app, copy your **User Code** (`Me → Settings → Account and Security → User Code`).
2. Paste it into Luma and scan the generated QR code (`Me → Scan` in the top right of the app).
3. Luma fetches your device's `local_key`, scans your LAN for its IP, and connects locally over port `6668`.

> **Router tip:** Some mesh routers/extenders filter broadcast UDP or ARP between 5 GHz and 2.4 GHz clients. If LAN discovery doesn't find your light automatically, Luma lets you enter its local IP (from your router's device list) directly in the panel.

## CLI Usage

```bash
# Modes
luma movie                              # Real-time Wayland screen ambilight
luma movie -m DP-1 -r top --smoothing 0.25
luma music --sensitivity 1.2            # PipeWire FFT music reactive
luma aurora / fire / ocean / prism      # Ambient shaders

# Colors & Desk Lamp
luma color cyan -b 80                   # Named color, #RRGGBB, or R,G,B
luma desk on -b 75 -t 40                # Front white desk light (0=warm, 100=cool)
luma desk off                           # Turn off desk light without stopping backlight
luma backlight off                      # Turn off RGB backlight independently

# Master Power & Status
luma toggle / on / off
luma status --json
luma discover                           # Listen for Tuya UDP broadcasts
```

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
omarchy plugin validate .
```

## License

MIT — see [LICENSE](LICENSE).
