//! PipeWire/PulseAudio monitor capture + real Radix-2 FFT music-reactive analyzer.

use std::f32::consts::PI;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdout, Command};

use crate::color::Hsv;

pub const SAMPLE_RATE: f32 = 16_000.0;
pub const FFT_SIZE: usize = 1024;

/// Stateful Radix-2 FFT spectral-flux beat & mood synthesizer.
pub struct MusicAnalyzer {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    prev_mags: Vec<f32>,
    flux_avg: f32,
    peak_rms: f32,
    hue: f32,
    brightness: f32,
    idle_phase: f32,
    cooldown_sec: f32,
}

impl Default for MusicAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicAnalyzer {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let window = (0..FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos()))
            .collect();
        Self {
            fft,
            window,
            prev_mags: vec![0.0; FFT_SIZE / 2],
            flux_avg: 0.05,
            peak_rms: 0.08,
            hue: 210.0,
            brightness: 0.20,
            idle_phase: 0.0,
            cooldown_sec: 0.0,
        }
    }

    /// Analyze one frame of `FFT_SIZE` normalized mono samples (`[-1.0, 1.0]`) and return target HSV.
    pub fn process_frame(
        &mut self,
        samples: &[f32],
        dt: f32,
        sensitivity: f32,
        max_brightness: f32,
    ) -> Hsv {
        let n = samples.len().min(FFT_SIZE);
        if n == 0 {
            return Hsv::new(self.hue, 0.8, 0.12);
        }

        let mut rms_sq = 0.0f32;
        let mut buf = vec![Complex::new(0.0f32, 0.0f32); FFT_SIZE];
        for i in 0..n {
            let x = samples[i];
            rms_sq += x * x;
            buf[i].re = x * self.window[i];
        }
        let rms = (rms_sq / n as f32).sqrt();

        self.fft.process(&mut buf);

        let bin_hz = SAMPLE_RATE / FFT_SIZE as f32;
        let mut bass = 0.0f32;
        let mut mid = 0.0f32;
        let mut high = 0.0f32;
        let mut bass_flux = 0.0f32;
        let mut weighted_freq = 0.0f32;
        let mut mag_sum = 0.0f32;

        for (k, c) in buf.iter().enumerate().take(FFT_SIZE / 2).skip(1) {
            let mag = c.norm() / (FFT_SIZE as f32 * 0.5);
            let freq = k as f32 * bin_hz;

            if freq <= 180.0 {
                bass += mag * mag;
                let diff = mag - self.prev_mags[k];
                if diff > 0.0 {
                    bass_flux += diff;
                }
            } else if freq <= 2000.0 {
                mid += mag * mag;
            } else {
                high += mag * mag;
            }

            weighted_freq += freq * mag;
            mag_sum += mag;
            self.prev_mags[k] = mag;
        }

        let bass_e = bass.sqrt();
        let mid_e = mid.sqrt();
        let high_e = high.sqrt();
        let spectral_centroid = if mag_sum > 1e-6 {
            (weighted_freq / mag_sum).clamp(100.0, 6000.0)
        } else {
            500.0
        };

        self.peak_rms = (self.peak_rms * 0.985).max(0.015).max(rms);
        let norm_energy = ((rms / (self.peak_rms + 1e-5)) * sensitivity).clamp(0.0, 1.0);
        self.cooldown_sec = (self.cooldown_sec - dt).max(0.0);

        let is_beat = bass_flux > self.flux_avg * 1.55 && rms > 0.012 && self.cooldown_sec <= 0.0;
        self.flux_avg = self.flux_avg * 0.86 + bass_flux * 0.14;

        let (target_s, target_v) = if rms < 0.0025 {
            self.idle_phase += dt * 0.45;
            self.hue = (self.hue + dt * 4.0).rem_euclid(360.0);
            (0.80, 0.12 + 0.04 * self.idle_phase.sin())
        } else {
            let centroid_norm = ((spectral_centroid - 150.0) / 3500.0).clamp(0.0, 1.0);
            if is_beat {
                self.cooldown_sec = 0.22;
                self.hue = (self.hue + 34.0 + 42.0 * centroid_norm).rem_euclid(360.0);
            } else {
                self.hue = (self.hue + dt * (10.0 + 55.0 * centroid_norm)).rem_euclid(360.0);
            }

            let bass_ratio = bass_e / (bass_e + mid_e + high_e + 1e-5);
            let max_b = max_brightness.clamp(0.15, 1.0);
            let floor_b = (max_b * 0.16).max(0.08);
            let v = floor_b + (max_b - floor_b) * norm_energy.powf(0.85);
            let s = (0.76 + 0.24 * bass_ratio).min(1.0);
            (s, v)
        };

        // Fast attack, graceful release
        let blend = if target_v > self.brightness {
            0.65
        } else {
            0.28
        };
        self.brightness += blend * (target_v - self.brightness);

        Hsv::new(self.hue, target_s, self.brightness)
    }
}

/// Async PipeWire/PulseAudio monitor stream backed by `parec`.
pub struct AudioMonitorStream {
    child: Child,
    stdout: ChildStdout,
    raw_buf: Vec<u8>,
    samples: Vec<f32>,
}

impl AudioMonitorStream {
    pub async fn start() -> Result<Self> {
        let sink_out = Command::new("pactl")
            .arg("get-default-sink")
            .kill_on_drop(true)
            .output()
            .await
            .context("failed to query default PipeWire/PulseAudio sink via pactl")?;
        let sink = String::from_utf8_lossy(&sink_out.stdout).trim().to_string();
        if sink.is_empty() {
            return Err(anyhow!("no default audio sink found"));
        }

        let mut child = Command::new("parec")
            .args([
                &format!("--device={sink}.monitor"),
                "--format=s16le",
                "--rate=16000",
                "--channels=1",
                "--latency-msec=40",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("failed to spawn parec")?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("parec stdout pipe missing"))?;

        Ok(Self {
            child,
            stdout,
            raw_buf: vec![0u8; FFT_SIZE * 2],
            samples: vec![0.0f32; FFT_SIZE],
        })
    }

    pub async fn read_samples(&mut self) -> Result<&[f32]> {
        self.stdout
            .read_exact(&mut self.raw_buf)
            .await
            .context("audio monitor stream ended")?;
        let (frames, _) = self.raw_buf.as_chunks::<2>();
        for (sample, &bytes) in self.samples.iter_mut().zip(frames) {
            *sample = f32::from(i16::from_le_bytes(bytes)) / 32_768.0;
        }
        Ok(&self.samples)
    }

    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}
