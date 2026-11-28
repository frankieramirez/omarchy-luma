pub mod client;
pub mod discovery;
pub mod protocol;
pub mod sharing;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::color::Hsv;

/// Supported Tuya local LAN protocol versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TuyaVersion {
    #[serde(rename = "3.3")]
    #[default]
    V33,
    #[serde(rename = "3.4")]
    V34,
    #[serde(rename = "3.5")]
    V35,
}

impl TuyaVersion {
    pub const ALL: [Self; 3] = [Self::V33, Self::V34, Self::V35];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V33 => "3.3",
            Self::V34 => "3.4",
            Self::V35 => "3.5",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "3.3" => Some(Self::V33),
            "3.4" => Some(Self::V34),
            "3.5" => Some(Self::V35),
            _ => None,
        }
    }
}

/// Encode Tuya Type-B `colour_data_v2` (DP 24): `HHHHSSSSVVVV` (H: 0..360, S/V: 0..1000).
pub fn encode_dp24(hsv: Hsv) -> String {
    let h = (hsv.h.round() as u32) % 360;
    let s = (hsv.s * 1000.0).round().clamp(0.0, 1000.0) as u32;
    let v = (hsv.v * 1000.0).round().clamp(10.0, 1000.0) as u32;
    format!("{h:04x}{s:04x}{v:04x}")
}

/// Encode Tuya `control_data` (DP 28): `MHHHHSSSSVVVVBBBBTTTT` (`M`: 0=direct, 1=gradient).
pub fn encode_dp28(hsv: Hsv, gradient: bool) -> String {
    let mode = u8::from(gradient);
    let h = (hsv.h.round() as u32) % 360;
    let s = (hsv.s * 1000.0).round().clamp(0.0, 1000.0) as u32;
    let v = (hsv.v * 1000.0).round().clamp(10.0, 1000.0) as u32;
    format!("{mode}{h:04x}{s:04x}{v:04x}00000000")
}

/// Helper to build a typed Tuya DPS map.
pub type DpsMap = BTreeMap<String, Value>;
