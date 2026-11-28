use std::process::Command;

use anyhow::{Context, Result, anyhow};

use crate::color::RgbGrid;

/// Fallback Wayland screen capture via `grim -t ppm -s 0.04`.
pub fn capture_grim(output_name: Option<&str>) -> Result<RgbGrid> {
    let mut cmd = Command::new("timeout");
    cmd.args(["--kill-after=1s", "2s", "grim", "-t", "ppm", "-s", "0.04"]);
    if let Some(out) = output_name {
        cmd.args(["-o", out]);
    }
    cmd.arg("-");

    let output = cmd.output().context("failed to execute grim")?;
    if !output.status.success() {
        return Err(anyhow!(
            "grim exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_ppm(&output.stdout)
}

/// Zero-dependency binary PPM (`P6`) parser.
pub fn parse_ppm(data: &[u8]) -> Result<RgbGrid> {
    let mut idx = 0usize;
    let mut tokens: Vec<&str> = Vec::with_capacity(4);

    while tokens.len() < 4 && idx < data.len() {
        // Skip whitespace & PPM comments
        while idx < data.len() {
            if data[idx] == b'#' {
                while idx < data.len() && data[idx] != b'\n' {
                    idx += 1;
                }
            } else if data[idx].is_ascii_whitespace() {
                idx += 1;
            } else {
                break;
            }
        }
        let start = idx;
        while idx < data.len() && !data[idx].is_ascii_whitespace() && data[idx] != b'#' {
            idx += 1;
        }
        if start < idx {
            let tok = std::str::from_utf8(&data[start..idx]).context("invalid PPM header")?;
            tokens.push(tok);
        }
    }

    if tokens.len() < 4 || tokens[0] != "P6" {
        return Err(anyhow!("unsupported or truncated PPM header"));
    }
    // Consume the single whitespace separator after maxval
    if idx < data.len() && data[idx].is_ascii_whitespace() {
        idx += 1;
    }

    let width: u32 = tokens[1].parse().context("invalid PPM width")?;
    let height: u32 = tokens[2].parse().context("invalid PPM height")?;
    let expected = (width as usize) * (height as usize) * 3;
    if data.len().saturating_sub(idx) < expected {
        return Err(anyhow!("truncated PPM pixel payload"));
    }

    Ok(RgbGrid {
        width,
        height,
        pixels: data[idx..idx + expected].to_vec(),
    })
}
