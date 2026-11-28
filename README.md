# Luma (`omarchy-luma`)

**Native Rust smart-light ambilight, FFT audio-reactive controller, and Omarchy shell bar plugin** for Tuya / Smart Life / Colorpanda Wi-Fi lights.

Pair through the mobile app once. Day-to-day lighting commands go directly to your light over the LAN.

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

### 1. Add the Omarchy bar widget

```bash
omarchy plugin add https://github.com/frankieramirez/omarchy-luma.git --enable
```

### 2. Install the `luma` binary & background daemon

**Option A — Prebuilt GitHub Release binary (with SHA-256 verification, no Rust required):**

```bash
# Download the latest release tarball and checksums from:
# https://github.com/frankieramirez/omarchy-luma/releases/latest
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf luma-x86_64-unknown-linux-gnu.tar.gz
install -Dm755 luma ~/.local/bin/luma
install -Dm644 ~/.config/omarchy/plugins/io.github.frankieramirez.luma/packaging/luma.service ~/.config/systemd/user/luma.service
systemctl --user daemon-reload
systemctl --user enable --now luma.service
```

**Option B — Build from source (uses the cloned plugin checkout):**

```bash
cd ~/.config/omarchy/plugins/io.github.frankieramirez.luma
./packaging/install.sh
```

**Option C — Arch `PKGBUILD`:**

```bash
cd ~/.config/omarchy/plugins/io.github.frankieramirez.luma/packaging
makepkg -si
systemctl --user enable --now luma.service
```

### 3. Pair your light (no Tuya Developer account needed)

Click the **Luma** bulb icon in your Omarchy bar (or run `luma setup` in a terminal):
1. In your **Smart Life**, **Tuya Smart**, or **Colorpanda** mobile app, copy your **User Code** (`Me → Settings → Account and Security → User Code`).
2. Paste it into Luma and scan the generated QR code (`Me → Scan` in the top right of the app).
3. Choose your light from the discovered devices, select its hardware type, and confirm its LAN address. Luma probes the protocol version before saving. You can pair another light or choose **Finish**. Device keys stay in the daemon and its private configuration file.

> **Router tip:** Some mesh routers/extenders filter broadcast UDP or ARP between 5 GHz and 2.4 GHz clients. If LAN discovery doesn't find your light automatically, Luma lets you enter its local IP (from your router's device list) directly in the panel.

If a paired lamp stops reconnecting after a reboot, see [Lamp times out after reboot](#lamp-times-out-after-reboot).

## Using the panel

Tab and Shift+Tab move between controls. Space or Enter activates a switch, swatch, or button. Use the arrow keys on sliders and the hue control. Escape closes the panel. Ctrl+Tab switches to the next bar panel.

Choose **Save scene…** to name the current desk and backlight settings. Select a saved name to restore both zones. Typing an existing name offers **Update**. Scenes and last-used settings belong to the selected device. Movie brightness stays visible, with monitor, region, smoothing, and vibrance under **Movie settings**.

The panel shows **Updating light…** until the device acknowledges the requested switch settings. The first connection starts from the device's reported work mode. On bars that expose a single work mode, Luma establishes the two zone settings before reporting ready. Later selections restore that light's saved settings.

## Troubleshooting

### Lamp times out after reboot

If `luma.service` is active but Luma reports a connection timeout on TCP port `6668`, check whether your router still lists the lamp online at Luma’s saved IPv4 address. Match the MAC address if available. If the IP changed, confirm the new address in Luma’s pairing panel first.

```bash
systemctl --user is-active luma.service
luma status --json | jq '{ip, mac, connected, error}'
nmcli device status
```

On your home Wi-Fi, set `wifi_if` to the connected Wi-Fi interface shown above. Run these commands in the same Bash shell.

```bash
wifi_if=wlp2s0  # Replace with your Wi-Fi interface
lamp_ip=$(luma status --json | jq -er '.ip | select(length > 0)')
gateway=$(nmcli -g IP4.GATEWAY device show "$wifi_if")
profile_uuid=$(nmcli -g GENERAL.CON-UUID device show "$wifi_if")
lamp_route="${lamp_ip:?}/32 ${gateway:?}"
ip -4 route get "$lamp_ip"
ip neigh show to "$lamp_ip" dev "$wifi_if"
```

If the route goes directly over Wi-Fi and the neighbor entry stays `FAILED` or `INCOMPLETE` during retries, the desktop can’t resolve the lamp’s MAC address. A manual neighbor entry can disappear on reboot. Try a temporary route through the home router for just the lamp (`/32`).

```bash
nmcli device modify "$wifi_if" +ipv4.routes "$lamp_route"
```

Luma retries automatically. Give it a few seconds, then check for a route via your gateway and a status of `connected: true`, `power_pending: false`, and an empty `error`.

```bash
ip -4 route show exact "$lamp_ip/32"
luma status --json | jq '{connected, power_pending, error}'
```

If the trial works, save the route to this Wi-Fi profile. After the next reboot, set the variables again and repeat the two checks above before sending a lighting command.

```bash
nmcli connection modify uuid "$profile_uuid" +ipv4.routes "$lamp_route"
```

To undo the change, use the same interface, profile, lamp IP, and gateway. The first command removes the saved route if you added it. The second removes the active trial route. [NetworkManager command reference](https://networkmanager.dev/docs/api/latest/nmcli.html).

```bash
nmcli connection modify uuid "$profile_uuid" -ipv4.routes "$lamp_route"  # If saved
nmcli device modify "$wifi_if" -ipv4.routes "$lamp_route"
```

## External Dependencies

- **Required:** `luma` binary (built from this repo or downloaded from GitHub Releases) running under `luma.service` (no `sudo` or `pkexec` is required).
- **Optional (already included in Omarchy):**
  - `hyprland` (`hyprctl`) for automatic focused-monitor detection
  - `grim` as a fallback screen-capture backend if the Wayland compositor does not expose `zwlr_screencopy_manager_v1`
  - `pipewire-pulse` (`pactl`, `parec`) for live desktop audio capture in FFT Music mode

## Removal / Uninstall

```bash
omarchy plugin remove io.github.frankieramirez.luma
systemctl --user disable --now luma.service
rm -f ~/.local/bin/luma ~/.config/systemd/user/luma.service
rm -rf ~/.config/luma   # optional: deletes saved device keys and preferences
```

## CLI Usage

```bash
# Modes
luma movie                              # Real-time Wayland screen ambilight
luma movie -m DP-1 -r top --smoothing 0.25
luma music --sensitivity 1.2            # PipeWire FFT music reactive
luma aurora --speed 1.2                 # Also available: fire, ocean, prism

# Colors & Desk Lamp
luma color cyan -b 80                   # Named color, #RRGGBB, or R,G,B
luma desk on -b 75 -t 40                # Front white desk light (0=warm, 100=cool)
luma desk off                           # Turn off desk light without stopping backlight
luma backlight off                      # Turn off RGB backlight independently

# Master Power & Status
luma toggle                              # Or set master power with luma on or luma off
luma save-scene Work
luma apply-scene Work
luma retry-input                        # Retry the current screen or audio source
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
