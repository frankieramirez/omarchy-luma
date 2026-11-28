pub mod grim;
pub mod wayland;

use std::process::Command;

use anyhow::Result;
use serde::Deserialize;
use tracing::warn;

use crate::color::RgbGrid;

#[derive(Debug, Clone, Deserialize)]
struct HyprMonitor {
    name: String,
    #[serde(default)]
    focused: bool,
}

/// Enumerate connected Wayland monitors (Hyprland `hyprctl monitors -j` when available).
pub fn list_monitors() -> Vec<(String, bool)> {
    let Ok(out) = Command::new("hyprctl").args(["monitors", "-j"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    serde_json::from_slice::<Vec<HyprMonitor>>(&out.stdout)
        .map(|v| v.into_iter().map(|m| (m.name, m.focused)).collect())
        .unwrap_or_default()
}

/// Resolve `"focused"`, `"all"`, or an explicit monitor name to an optional output name.
pub fn resolve_monitor(monitor_pref: &str, cached_monitors: &[(String, bool)]) -> Option<String> {
    if monitor_pref.eq_ignore_ascii_case("all") {
        return None;
    }
    if !monitor_pref.eq_ignore_ascii_case("focused") {
        return Some(monitor_pref.to_string());
    }
    if let Some((name, _)) = cached_monitors.iter().find(|(_, focused)| *focused) {
        return Some(name.clone());
    }
    cached_monitors.first().map(|(name, _)| name.clone())
}

/// Unified screen capture backend: prefers zero-subprocess native Wayland `wlr-screencopy`,
/// transparently falling back to `grim` if the compositor doesn't advertise it.
pub struct ScreenCapturer {
    wayland: Option<wayland::WaylandCapturer>,
    wayland_failed: bool,
}

impl Default for ScreenCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenCapturer {
    pub fn new() -> Self {
        let wayland = match wayland::WaylandCapturer::connect() {
            Ok(w) => Some(w),
            Err(e) => {
                warn!(error = %e, "native Wayland screencopy unavailable; falling back to grim");
                None
            }
        };
        Self {
            wayland_failed: wayland.is_none(),
            wayland,
        }
    }

    pub fn backend_name(&self) -> &'static str {
        if self.wayland.is_some() {
            "wayland-screencopy"
        } else {
            "grim"
        }
    }

    pub fn capture(&mut self, output_name: Option<&str>) -> Result<RgbGrid> {
        if let Some(wl) = self.wayland.as_mut() {
            match wl.capture(output_name) {
                Ok(grid) => return Ok(grid),
                Err(e) => {
                    warn!(error = %e, "Wayland screencopy error; falling back to grim");
                    self.wayland = None;
                    self.wayland_failed = true;
                }
            }
        } else if !self.wayland_failed
            && let Ok(wl) = wayland::WaylandCapturer::connect()
        {
            self.wayland = Some(wl);
            return self.capture(output_name);
        }

        grim::capture_grim(output_name)
    }
}
