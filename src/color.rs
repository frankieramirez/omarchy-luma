use serde::{Deserialize, Serialize};

/// HSV color with hue in `[0.0, 360.0)`, saturation in `[0.0, 1.0]`, value in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsv {
    pub h: f32,
    pub s: f32,
    pub v: f32,
}

impl Hsv {
    pub fn new(h: f32, s: f32, v: f32) -> Self {
        Self {
            h: h.rem_euclid(360.0),
            s: s.clamp(0.0, 1.0),
            v: v.clamp(0.0, 1.0),
        }
    }

    #[allow(clippy::many_single_char_names)]
    pub fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        let rf = f32::from(r) / 255.0;
        let gf = f32::from(g) / 255.0;
        let bf = f32::from(b) / 255.0;
        let mx = rf.max(gf).max(bf);
        let mn = rf.min(gf).min(bf);
        let d = mx - mn;

        let h = if d <= 1e-6 {
            0.0
        } else if (mx - rf).abs() <= 1e-6 {
            60.0 * (((gf - bf) / d).rem_euclid(6.0))
        } else if (mx - gf).abs() <= 1e-6 {
            60.0 * (((bf - rf) / d) + 2.0)
        } else {
            60.0 * (((rf - gf) / d) + 4.0)
        };

        let s = if mx <= 1e-6 { 0.0 } else { d / mx };
        Self::new(h, s, mx)
    }

    #[allow(clippy::many_single_char_names)]
    pub fn to_rgb(self) -> (u8, u8, u8) {
        let h = self.h.rem_euclid(360.0);
        let s = self.s.clamp(0.0, 1.0);
        let v = self.v.clamp(0.0, 1.0);
        let c = v * s;
        let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
        let m = v - c;

        let (r1, g1, b1) = match h {
            h if h < 60.0 => (c, x, 0.0),
            h if h < 120.0 => (x, c, 0.0),
            h if h < 180.0 => (0.0, c, x),
            h if h < 240.0 => (0.0, x, c),
            h if h < 300.0 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };

        (
            ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        )
    }

    pub fn to_hex(self) -> String {
        let (r, g, b) = self.to_rgb();
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    pub fn to_preview_hex(self) -> String {
        Self::new(self.h, self.s, self.v.max(0.28)).to_hex()
    }
}

/// Approximate 2700K warm -> 6500K cool white tint for UI previews.
pub fn white_to_hex(temp_pct: f32, bright_pct: f32) -> String {
    let t = (temp_pct / 100.0).clamp(0.0, 1.0);
    let b = (bright_pct / 100.0).clamp(0.35, 1.0);
    let r = ((255.0 * (1.0 - 0.14 * t)) * b).round().clamp(0.0, 255.0) as u8;
    let g = ((198.0 + 46.0 * t) * b).round().clamp(0.0, 255.0) as u8;
    let bl = ((140.0 + 115.0 * t) * b).round().clamp(0.0, 255.0) as u8;
    format!("#{r:02x}{g:02x}{bl:02x}")
}

/// Parse a named color, `#RRGGBB` hex, or `R,G,B` triplet into `(r, g, b)`.
pub fn parse_color_spec(spec: &str) -> Result<(u8, u8, u8), String> {
    let s = spec.trim().to_ascii_lowercase();
    let named = match s.as_str() {
        "red" => Some((255, 0, 0)),
        "ember" => Some((255, 45, 10)),
        "orange" => Some((255, 110, 0)),
        "amber" => Some((255, 165, 20)),
        "yellow" => Some((255, 220, 0)),
        "gold" => Some((255, 195, 30)),
        "green" => Some((0, 255, 50)),
        "emerald" => Some((16, 235, 110)),
        "mint" => Some((40, 255, 165)),
        "cyan" => Some((0, 220, 255)),
        "blue" => Some((0, 80, 255)),
        "cobalt" => Some((25, 95, 255)),
        "indigo" => Some((75, 0, 255)),
        "purple" => Some((160, 0, 255)),
        "violet" => Some((150, 45, 255)),
        "magenta" => Some((255, 0, 180)),
        "pink" => Some((255, 60, 140)),
        "rose" => Some((255, 45, 105)),
        "warm" => Some((255, 190, 120)),
        "white" => Some((255, 255, 255)),
        _ => None,
    };
    if let Some(rgb) = named {
        return Ok(rgb);
    }

    if let Some(hex_str) = s.strip_prefix('#')
        && hex_str.len() == 6
    {
        let r = u8::from_str_radix(&hex_str[0..2], 16).map_err(|e| e.to_string())?;
        let g = u8::from_str_radix(&hex_str[2..4], 16).map_err(|e| e.to_string())?;
        let b = u8::from_str_radix(&hex_str[4..6], 16).map_err(|e| e.to_string())?;
        return Ok((r, g, b));
    }

    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() == 3 {
        let r = parts[0].trim().parse::<u8>().map_err(|e| e.to_string())?;
        let g = parts[1].trim().parse::<u8>().map_err(|e| e.to_string())?;
        let b = parts[2].trim().parse::<u8>().map_err(|e| e.to_string())?;
        return Ok((r, g, b));
    }

    Err(format!(
        "unknown color '{spec}' (use a color name, #RRGGBB, or R,G,B)"
    ))
}

/// Screen sub-region for ambilight sampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SampleRegion {
    #[default]
    Full,
    Top,
    Center,
}

impl SampleRegion {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "full" => Some(Self::Full),
            "top" => Some(Self::Top),
            "center" => Some(Self::Center),
            _ => None,
        }
    }
}

/// Compact RGB frame passed from any capture backend into the color extractor.
#[derive(Debug, Clone)]
pub struct RgbGrid {
    pub width: u32,
    pub height: u32,
    /// Packed `width * height * 3` RGB bytes.
    pub pixels: Vec<u8>,
}

/// Cinema-grade dominant ambient color extraction.
///
/// - Ignores near-black pixels (`max(r,g,b) < 18`) when computing hue so widescreen
///   2.39:1 letterbox bars never skew the result.
/// - Votes into a circular 36-bin hue histogram weighted by chroma and saturation so
///   contrasting colors (e.g. blue sky + warm fire) pick the dominant vibrant tone
///   instead of averaging to muddy gray.
/// - Blends Rec.709 luminance with HSV value so saturated red/blue scenes still glow
///   vividly while dark shadows dim smoothly to `min_brightness`.
#[allow(clippy::many_single_char_names)]
pub fn extract_movie_hsv(
    frame: &RgbGrid,
    region: SampleRegion,
    saturation_boost: f32,
    min_brightness: f32,
    max_brightness: f32,
) -> Hsv {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 || frame.pixels.len() < w * h * 3 {
        return Hsv::new(0.0, 0.0, min_brightness);
    }

    let (x0, x1, y0, y1) = match region {
        SampleRegion::Full => (0, w, 0, h),
        SampleRegion::Top => (0, w, 0, ((h * 45) / 100).max(1)),
        SampleRegion::Center => (
            (w * 12) / 100,
            ((w * 88) / 100).max(1),
            (h * 15) / 100,
            ((h * 85) / 100).max(1),
        ),
    };

    let mut bins = [0.0f32; 36];
    let mut bin_r = [0.0f32; 36];
    let mut bin_g = [0.0f32; 36];
    let mut bin_b = [0.0f32; 36];

    let mut active_luma_sum = 0.0f32;
    let mut active_count = 0usize;
    let mut total_luma_sum = 0.0f32;
    let mut total_count = 0usize;
    let mut mean_r = 0.0f32;
    let mut mean_g = 0.0f32;
    let mut mean_b = 0.0f32;

    for y in y0..y1 {
        let row_off = y * w * 3;
        for x in x0..x1 {
            let off = row_off + x * 3;
            let r = frame.pixels[off];
            let g = frame.pixels[off + 1];
            let b = frame.pixels[off + 2];

            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let rf = f32::from(r);
            let gf = f32::from(g);
            let bf = f32::from(b);

            let rec709 = (0.2126 * rf + 0.7152 * gf + 0.0722 * bf) / 255.0;
            let luma = 0.5 * rec709 + 0.5 * (f32::from(mx) / 255.0);
            total_luma_sum += luma;
            total_count += 1;

            if mx < 18 {
                continue;
            }

            active_count += 1;
            active_luma_sum += luma;
            mean_r += rf;
            mean_g += gf;
            mean_b += bf;

            let d = f32::from(mx - mn);
            let chroma = d / 255.0;
            if chroma < 0.06 {
                continue;
            }

            let val = f32::from(mx) / 255.0;
            let sat = chroma / val;
            let hue = if mx == r {
                60.0 * (((gf - bf) / d).rem_euclid(6.0))
            } else if mx == g {
                60.0 * (((bf - rf) / d) + 2.0)
            } else {
                60.0 * (((rf - gf) / d) + 4.0)
            };

            let idx = ((hue / 10.0) as usize) % 36;
            let weight = sat.powf(1.6) * val.powf(0.8) * chroma;
            bins[idx] += weight;
            bin_r[idx] += rf * weight;
            bin_g[idx] += gf * weight;
            bin_b[idx] += bf * weight;
        }
    }

    if active_count == 0 || total_count == 0 {
        return Hsv::new(0.0, 0.0, min_brightness.clamp(0.02, 1.0));
    }

    let inv_active = 1.0 / active_count as f32;
    let avg_hsv = Hsv::from_rgb(
        (mean_r * inv_active).round() as u8,
        (mean_g * inv_active).round() as u8,
        (mean_b * inv_active).round() as u8,
    );

    let total_chroma_weight: f32 = bins.iter().sum();
    let (h_deg, s_raw) = if total_chroma_weight > 0.5 {
        let mut best_idx = 0usize;
        let mut best_score = -1.0f32;
        for i in 0..36 {
            let prev = bins[(i + 35) % 36];
            let next = bins[(i + 1) % 36];
            let score = prev * 0.5 + bins[i] + next * 0.5;
            if score > best_score {
                best_score = score;
                best_idx = i;
            }
        }

        let mut w_sum = 0.0f32;
        let (mut dr, mut dg, mut db) = (0.0f32, 0.0f32, 0.0f32);
        for (offset, mult) in [(35usize, 0.5f32), (0, 1.0), (1, 0.5)] {
            let j = (best_idx + offset) % 36;
            w_sum += bins[j] * mult;
            dr += bin_r[j] * mult;
            dg += bin_g[j] * mult;
            db += bin_b[j] * mult;
        }

        let dom = if w_sum > 0.0 {
            Hsv::from_rgb(
                (dr / w_sum).round().clamp(0.0, 255.0) as u8,
                (dg / w_sum).round().clamp(0.0, 255.0) as u8,
                (db / w_sum).round().clamp(0.0, 255.0) as u8,
            )
        } else {
            avg_hsv
        };

        let colorfulness = (total_chroma_weight / (active_count as f32 * 0.08 + 1e-6)).min(1.0);
        (
            dom.h,
            dom.s * colorfulness + avg_hsv.s * (1.0 - colorfulness),
        )
    } else {
        (avg_hsv.h, avg_hsv.s)
    };

    let s_out = if s_raw > 0.04 {
        (s_raw.powf(0.78) * saturation_boost).min(1.0)
    } else {
        s_raw
    };

    let scene_luma =
        0.65 * (active_luma_sum * inv_active) + 0.35 * (total_luma_sum / total_count as f32);
    let v_norm = scene_luma.clamp(0.0, 1.0).powf(0.72);
    let v_out = (min_brightness + (max_brightness - min_brightness) * v_norm).clamp(0.02, 1.0);
    Hsv::new(h_deg, s_out, v_out)
}

/// Polar-space EMA color smoother so hue transitions across 359° -> 1° wrap smoothly.
#[derive(Debug, Clone)]
pub struct ColorSmoother {
    alpha: f32,
    initialized: bool,
    cx: f32,
    cy: f32,
    v: f32,
}

impl ColorSmoother {
    pub fn new(smoothing: f32) -> Self {
        let mut s = Self {
            alpha: 0.65,
            initialized: false,
            cx: 0.0,
            cy: 0.0,
            v: 0.5,
        };
        s.set_smoothing(smoothing);
        s
    }

    pub fn set_smoothing(&mut self, smoothing: f32) {
        self.alpha = (1.0 - smoothing).clamp(0.05, 1.0);
    }

    pub fn reset(&mut self) {
        self.initialized = false;
    }

    pub fn update(&mut self, target: Hsv) -> Hsv {
        let rad = target.h.to_radians();
        let tx = target.s * rad.cos();
        let ty = target.s * rad.sin();
        if self.initialized {
            let a = self.alpha;
            self.cx += a * (tx - self.cx);
            self.cy += a * (ty - self.cy);
            self.v += a * (target.v - self.v);
        } else {
            self.cx = tx;
            self.cy = ty;
            self.v = target.v;
            self.initialized = true;
        }
        let out_s = self.cx.hypot(self.cy).min(1.0);
        let out_h = self.cy.atan2(self.cx).to_degrees().rem_euclid(360.0);
        Hsv::new(out_h, out_s, self.v)
    }
}

/// Shortest angular distance between two hues in degrees `[0.0, 180.0]`.
pub fn hue_delta_deg(a: f32, b: f32) -> f32 {
    (((a - b + 180.0).rem_euclid(360.0)) - 180.0).abs()
}
