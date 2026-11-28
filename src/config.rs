use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::color::SampleRegion;
use crate::tuya::TuyaVersion;

/// Device hardware profile controlling how DPs map to physical light channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeviceProfile {
    /// Dual-light monitor bar (e.g. Colorpanda FSKU002) where front white desk LEDs
    /// and rear RGB backlight share DP 20/21/22/23/24/28 with independent toggling.
    #[default]
    DualLightBar,
    /// Standard Tuya RGBCW smart bulb (white and colour modes are mutually exclusive).
    RgbcwBulb,
    /// RGB-only light strip or ambient bar without a separate white channel.
    RgbStrip,
}

impl DeviceProfile {
    pub const fn has_desk_light(self) -> bool {
        matches!(self, Self::DualLightBar | Self::RgbcwBulb)
    }

    pub const fn is_dual_zone(self) -> bool {
        matches!(self, Self::DualLightBar)
    }
}

/// Configured smart light entry stored in `~/.config/luma/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceConfig {
    pub id: String,
    pub name: String,
    pub ip: String,
    #[serde(default)]
    pub mac: Option<String>,
    pub local_key: String,
    #[serde(default)]
    pub version: TuyaVersion,
    #[serde(default)]
    pub profile: DeviceProfile,
}

/// Top-level user configuration (`~/.config/luma/config.toml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub active_device: Option<String>,
    #[serde(default)]
    pub devices: Vec<DeviceConfig>,
}

impl AppConfig {
    pub fn active(&self) -> Option<&DeviceConfig> {
        if let Some(ref id) = self.active_device
            && let Some(dev) = self.devices.iter().find(|d| &d.id == id || &d.name == id)
        {
            return Some(dev);
        }
        self.devices.first()
    }

    pub fn upsert_device(&mut self, dev: DeviceConfig) {
        if let Some(existing) = self.devices.iter_mut().find(|d| d.id == dev.id) {
            *existing = dev;
        } else {
            if self.active_device.is_none() {
                self.active_device = Some(dev.id.clone());
            }
            self.devices.push(dev);
        }
    }
}

/// Active RGB backlight mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BacklightMode {
    #[default]
    Movie,
    Music,
    Color,
    Aurora,
    Fire,
    Ocean,
    Prism,
}

impl BacklightMode {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "movie" => Some(Self::Movie),
            "music" => Some(Self::Music),
            "color" | "colour" => Some(Self::Color),
            "aurora" => Some(Self::Aurora),
            "fire" | "fireplace" => Some(Self::Fire),
            "ocean" => Some(Self::Ocean),
            "prism" | "rainbow" => Some(Self::Prism),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Music => "music",
            Self::Color => "color",
            Self::Aurora => "aurora",
            Self::Fire => "fire",
            Self::Ocean => "ocean",
            Self::Prism => "prism",
        }
    }
}

/// Tuya color streaming channel mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StreamMode {
    #[default]
    Gradient,
    Direct,
    Dp24,
}

/// Persisted user preferences (`~/.config/luma/prefs.toml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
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
    pub last_desk_on: bool,
    pub last_back_on: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            desk_on: false,
            desk_brightness: 80.0,
            desk_temp: 45.0,
            back_on: true,
            mode: BacklightMode::Movie,
            hue: 190.0,
            saturation: 100.0,
            brightness: 85.0,
            monitor: "focused".to_string(),
            region: SampleRegion::Full,
            smoothing: 0.35,
            movie_sat: 1.25,
            min_brightness: 10.0,
            music_sensitivity: 1.0,
            speed: 1.0,
            tuya_mode: StreamMode::Gradient,
            last_desk_on: false,
            last_back_on: true,
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("luma");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".config").join("luma")
}

pub fn runtime_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg);
    }
    PathBuf::from("/tmp")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn prefs_path() -> PathBuf {
    config_dir().join("prefs.toml")
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("luma.sock")
}

pub fn state_path() -> PathBuf {
    runtime_dir().join("luma-state.json")
}

pub fn qr_png_path() -> PathBuf {
    runtime_dir().join("luma-qr.png")
}

pub fn load_config() -> Result<AppConfig> {
    let path = config_path();
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read config at {}", path.display()))?;
    let cfg: AppConfig = toml::from_str(&raw)
        .with_context(|| format!("failed to parse config at {}", path.display()))?;
    Ok(cfg)
}

pub fn save_config(cfg: &AppConfig) -> Result<()> {
    let path = config_path();
    save_toml_atomic(&path, cfg, true)
}

/// Settings are keyed by stable Tuya device ID, independent of the display name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreferenceBook {
    pub devices: BTreeMap<String, Prefs>,
    #[serde(default)]
    pub scenes: BTreeMap<String, BTreeMap<String, Prefs>>,
}

impl PreferenceBook {
    pub fn load(active: Option<&DeviceConfig>) -> Result<Self> {
        let path = prefs_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)?;
        let table: toml::Table = toml::from_str(&raw)?;
        if table.contains_key("devices") {
            return Ok(toml::from_str(&raw)?);
        }
        let mut book = Self::default();
        if let Some(dev) = active {
            book.devices.insert(dev.id.clone(), toml::from_str(&raw)?);
            book.save()?;
        }
        Ok(book)
    }

    pub fn save(&self) -> Result<()> {
        save_toml_atomic(&prefs_path(), self, false)
    }
}

fn save_toml_atomic<T: Serialize>(path: &Path, value: &T, private: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(value)?;
    let tmp = path.with_extension("toml.tmp");
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(if private { 0o600 } else { 0o644 })
        .open(&tmp)?;
    if private {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(body.as_bytes())?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_vec(value)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
