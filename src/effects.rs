use crate::color::Hsv;
use crate::config::BacklightMode;

/// Evaluate a continuous procedural ambient shader at phase `phase` (radians/seconds).
pub fn evaluate_effect(mode: BacklightMode, phase: f32, max_brightness: f32) -> (Hsv, u64) {
    let max_b = max_brightness.clamp(0.10, 1.0);
    match mode {
        BacklightMode::Aurora => {
            let wave = 0.5 + 0.5 * (phase * 0.45).sin();
            let ripple = 0.5 + 0.5 * (phase * 1.15 + 1.3).sin();
            let h = 135.0 + 165.0 * (0.72 * wave + 0.28 * ripple);
            let s = 0.82 + 0.16 * (phase * 0.7).sin();
            let v = max_b * (0.55 + 0.45 * (0.5 + 0.5 * (phase * 0.85 + 0.5).sin()));
            (Hsv::new(h, s, v), 140)
        }
        BacklightMode::Fire => {
            let flicker = 0.45 * (phase * 3.1).sin()
                + 0.30 * (phase * 6.7 + 1.1).sin()
                + 0.25 * (phase * 11.3 + 2.4).sin();
            let f01 = (0.5 + 0.5 * flicker).clamp(0.0, 1.0);
            let h = 8.0 + 28.0 * f01;
            let s = 0.92 + 0.08 * (1.0 - f01);
            let v = max_b * (0.42 + 0.58 * f01.powf(0.85));
            (Hsv::new(h, s, v), 110)
        }
        BacklightMode::Ocean => {
            let swell = 0.5 + 0.5 * (phase * 0.55).sin();
            let foam = 0.5 + 0.5 * (phase * 1.35 + 2.0).sin();
            let h = 172.0 + 66.0 * (0.75 * swell + 0.25 * foam);
            let s = 0.75 + 0.22 * swell;
            let v = max_b * (0.45 + 0.55 * (0.5 + 0.5 * (phase * 0.72).sin()));
            (Hsv::new(h, s, v), 160)
        }
        BacklightMode::Prism => {
            let h = (phase * 28.0).rem_euclid(360.0);
            (Hsv::new(h, 0.96, max_b), 140)
        }
        _ => (Hsv::new(190.0, 1.0, max_b), 200),
    }
}
