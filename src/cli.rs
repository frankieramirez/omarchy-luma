use clap::{Parser, Subcommand, ValueEnum};

use crate::color::SampleRegion;
use crate::config::{BacklightMode, DeviceProfile};
use crate::ipc::PowerAction;

#[derive(Debug, Parser)]
#[command(
    name = "luma",
    version,
    about = "Native Rust smart-light ambilight, FFT music sync, and Omarchy controller"
)]
pub struct Cli {
    /// Emit raw JSON daemon state instead of human-readable status.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Run the persistent background controller daemon.
    Daemon,

    /// Interactive QR-code setup wizard to pair Tuya / Smart Life / Colorpanda lights.
    Setup {
        /// Account User Code from the app (Me -> Settings -> Account and Security -> User Code).
        #[arg(long)]
        user_code: Option<String>,
    },

    /// Scan local LAN (UDP 6666/6667/7000) for broadcasting Tuya devices.
    Discover {
        /// Scan duration in seconds.
        #[arg(long, default_value_t = 6)]
        seconds: u64,
    },

    /// Add or update a device manually in ~/.config/luma/config.toml.
    AddDevice {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        ip: String,
        #[arg(long)]
        local_key: Option<String>,
        #[arg(long)]
        mac: Option<String>,
        /// Protocol override for offline provisioning. By default, probe the device.
        #[arg(long)]
        version: Option<String>,
        #[arg(long, value_enum, default_value_t = CliProfile::DualLightBar)]
        profile: CliProfile,
    },

    /// Switch active device by ID or name.
    SelectDevice {
        id: String,
    },

    /// Start or cancel in-panel QR pairing through the daemon.
    QrStart {
        user_code: String,
    },
    QrCancel,
    /// Confirm a device discovered during QR pairing.
    PairDevice {
        id: String,
        #[arg(long)]
        ip: String,
        #[arg(long, value_enum)]
        profile: CliProfile,
    },
    /// Store both zones and their current settings for this light.
    SaveScene {
        name: String,
    },
    /// Restore a saved scene for this light.
    ApplyScene {
        name: String,
    },
    /// Retry the current capture or audio input.
    RetryInput,

    /// Control the front white desk light independently.
    Desk {
        #[arg(value_enum)]
        state: Option<CliPower>,
        #[arg(short, long)]
        brightness: Option<f32>,
        #[arg(short, long)]
        temp: Option<f32>,
    },

    /// Control the rear RGB backlight power independently.
    Backlight {
        #[arg(value_enum)]
        state: CliPower,
    },

    /// Switch active RGB backlight mode.
    Mode {
        #[arg(value_enum)]
        name: CliMode,
    },

    /// Start real-time screen-matching movie ambilight mode.
    Movie {
        #[arg(short, long)]
        monitor: Option<String>,
        #[arg(short, long, value_enum)]
        region: Option<CliRegion>,
        #[arg(long)]
        smoothing: Option<f32>,
        #[arg(long)]
        saturation: Option<f32>,
        #[arg(long)]
        max_brightness: Option<f32>,
    },

    /// Start `PipeWire` FFT audio-reactive music mode.
    Music {
        #[arg(long)]
        sensitivity: Option<f32>,
        #[arg(short, long)]
        brightness: Option<f32>,
    },

    /// Start Aurora northern-lights ambient mode.
    Aurora {
        #[arg(long)]
        speed: Option<f32>,
        #[arg(short, long)]
        brightness: Option<f32>,
    },

    /// Start Fireplace hearth ambient mode.
    Fire {
        #[arg(long)]
        speed: Option<f32>,
        #[arg(short, long)]
        brightness: Option<f32>,
    },

    /// Start Ocean bioluminescent wave mode.
    Ocean {
        #[arg(long)]
        speed: Option<f32>,
        #[arg(short, long)]
        brightness: Option<f32>,
    },

    /// Start Prism smooth rainbow cycle.
    Prism {
        #[arg(long)]
        speed: Option<f32>,
        #[arg(short, long)]
        brightness: Option<f32>,
    },

    /// Set a solid RGB color (name, #RRGGBB, R,G,B, or --hue/--sat).
    Color {
        color: Option<String>,
        #[arg(long)]
        hue: Option<f32>,
        #[arg(long)]
        sat: Option<f32>,
        #[arg(short, long)]
        brightness: Option<f32>,
    },

    /// Turn on white desk lamp (alias for `luma desk on`).
    White {
        #[arg(short, long)]
        brightness: Option<f32>,
        #[arg(short, long)]
        temp: Option<f32>,
    },

    /// Set a single daemon parameter (e.g. `luma set monitor DP-1`).
    Set {
        key: String,
        value: String,
    },

    /// Nudge brightness by delta (e.g. `luma nudge 5` or `luma nudge -5`).
    Nudge {
        #[arg(allow_hyphen_values = true)]
        delta: f32,
    },

    /// Master power controls.
    On,
    Off,
    Toggle,
    Status,
    Reconnect,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliPower {
    On,
    Off,
    Toggle,
}

impl From<CliPower> for PowerAction {
    fn from(v: CliPower) -> Self {
        match v {
            CliPower::On => Self::On,
            CliPower::Off => Self::Off,
            CliPower::Toggle => Self::Toggle,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliMode {
    Movie,
    Music,
    Color,
    Aurora,
    Fire,
    Ocean,
    Prism,
}

impl From<CliMode> for BacklightMode {
    fn from(v: CliMode) -> Self {
        match v {
            CliMode::Movie => Self::Movie,
            CliMode::Music => Self::Music,
            CliMode::Color => Self::Color,
            CliMode::Aurora => Self::Aurora,
            CliMode::Fire => Self::Fire,
            CliMode::Ocean => Self::Ocean,
            CliMode::Prism => Self::Prism,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliRegion {
    Full,
    Top,
    Center,
}

impl From<CliRegion> for SampleRegion {
    fn from(v: CliRegion) -> Self {
        match v {
            CliRegion::Full => Self::Full,
            CliRegion::Top => Self::Top,
            CliRegion::Center => Self::Center,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliProfile {
    DualLightBar,
    RgbcwBulb,
    RgbStrip,
}

impl From<CliProfile> for DeviceProfile {
    fn from(v: CliProfile) -> Self {
        match v {
            CliProfile::DualLightBar => Self::DualLightBar,
            CliProfile::RgbcwBulb => Self::RgbcwBulb,
            CliProfile::RgbStrip => Self::RgbStrip,
        }
    }
}
