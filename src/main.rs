use std::io::{self, BufRead, IsTerminal, Write};
use std::time::Duration;

use anyhow::{Result, anyhow};
use clap::Parser;
use serde_json::json;
use tokio::sync::mpsc;

use omarchy_luma::cli::CliProfile;
use omarchy_luma::cli::{Cli, Commands};
use omarchy_luma::color::parse_color_spec;
use omarchy_luma::config::BacklightMode;
use omarchy_luma::daemon::run_daemon;
use omarchy_luma::ipc::{DaemonState, IpcCommand, PowerAction, send_ipc};
use omarchy_luma::tuya::TuyaVersion;
use omarchy_luma::tuya::client::detect_version;
use omarchy_luma::tuya::discovery::discover_lan;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Daemon => return run_daemon().await,
        Commands::Discover { seconds } => {
            let devs = discover_lan(Duration::from_secs(seconds)).await;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&devs)?);
            } else if devs.is_empty() {
                println!("No Tuya UDP broadcasts received in {seconds}s.");
            } else {
                for d in devs {
                    println!(
                        "id={}  ip={}  version={}  product={}",
                        d.id, d.ip, d.version, d.product_key
                    );
                }
            }
            return Ok(());
        }
        Commands::Setup { user_code } => {
            run_setup_wizard(user_code).await?;
            return Ok(());
        }
        cmd => {
            let state = dispatch_ipc(cmd).await?;
            print_state(&state, cli.json)?;
        }
    }
    Ok(())
}

async fn dispatch_ipc(cmd: Commands) -> Result<DaemonState> {
    match cmd {
        Commands::AddDevice {
            id,
            name,
            ip,
            local_key,
            mac,
            version,
            profile,
        } => {
            let local_key = match local_key {
                Some(key) => key,
                None if !io::stdin().is_terminal() => {
                    let mut key = String::new();
                    io::stdin().read_line(&mut key)?;
                    key.trim_end_matches(['\r', '\n']).to_owned()
                }
                None => {
                    anyhow::bail!("Provide the local key on standard input or with --local-key")
                }
            };
            anyhow::ensure!(local_key.len() == 16, "Local key must be exactly 16 bytes");
            let version = if let Some(value) = version {
                TuyaVersion::parse(&value).ok_or_else(|| anyhow!("Unsupported protocol version"))?
            } else {
                detect_version(&id, &ip, &local_key).await?.0
            };
            send_ipc(&IpcCommand::AddDevice {
                id,
                name,
                ip,
                local_key,
                mac,
                version: Some(version),
                profile: Some(profile.into()),
            })
            .await
        }
        Commands::SelectDevice { id } => send_ipc(&IpcCommand::SelectDevice { id }).await,
        Commands::QrStart { user_code } => send_ipc(&IpcCommand::QrStart { user_code }).await,
        Commands::PairDevice { id, ip, profile } => {
            send_ipc(&IpcCommand::PairDevice {
                id,
                ip,
                profile: profile.into(),
            })
            .await
        }
        Commands::SaveScene { name } => send_ipc(&IpcCommand::SaveScene { name }).await,
        Commands::ApplyScene { name } => send_ipc(&IpcCommand::ApplyScene { name }).await,
        Commands::RetryInput => send_ipc(&IpcCommand::RetryInput).await,
        Commands::QrCancel => send_ipc(&IpcCommand::QrCancel).await,
        Commands::Desk {
            state,
            brightness,
            temp,
        } => {
            send_ipc(&IpcCommand::Desk {
                value: state.map(Into::into),
                brightness,
                temp,
            })
            .await
        }
        Commands::White { brightness, temp } => {
            send_ipc(&IpcCommand::Desk {
                value: Some(PowerAction::On),
                brightness,
                temp,
            })
            .await
        }
        Commands::Backlight { state } => {
            send_ipc(&IpcCommand::Backlight {
                value: state.into(),
            })
            .await
        }
        Commands::Mode { name } => send_ipc(&IpcCommand::SetMode { mode: name.into() }).await,
        Commands::Movie {
            monitor,
            region,
            smoothing,
            saturation,
            max_brightness,
        } => {
            if let Some(m) = monitor {
                send_ipc(&IpcCommand::SetParam {
                    key: "monitor".into(),
                    value: json!(m),
                })
                .await?;
            }
            if let Some(r) = region {
                send_ipc(&IpcCommand::SetParam {
                    key: "region".into(),
                    value: serde_json::to_value(omarchy_luma::color::SampleRegion::from(r))?,
                })
                .await?;
            }
            if let Some(sm) = smoothing {
                send_ipc(&IpcCommand::SetParam {
                    key: "smoothing".into(),
                    value: json!(sm),
                })
                .await?;
            }
            if let Some(sat) = saturation {
                send_ipc(&IpcCommand::SetParam {
                    key: "movie_sat".into(),
                    value: json!(sat),
                })
                .await?;
            }
            if let Some(b) = max_brightness {
                send_ipc(&IpcCommand::SetParam {
                    key: "brightness".into(),
                    value: json!(b),
                })
                .await?;
            }
            send_ipc(&IpcCommand::SetMode {
                mode: BacklightMode::Movie,
            })
            .await
        }
        Commands::Music {
            sensitivity,
            brightness,
        } => {
            if let Some(s) = sensitivity {
                send_ipc(&IpcCommand::SetParam {
                    key: "music_sensitivity".into(),
                    value: json!(s),
                })
                .await?;
            }
            if let Some(b) = brightness {
                send_ipc(&IpcCommand::SetParam {
                    key: "brightness".into(),
                    value: json!(b),
                })
                .await?;
            }
            send_ipc(&IpcCommand::SetMode {
                mode: BacklightMode::Music,
            })
            .await
        }
        Commands::Aurora { speed, brightness } => {
            run_effect_cmd(BacklightMode::Aurora, speed, brightness).await
        }
        Commands::Fire { speed, brightness } => {
            run_effect_cmd(BacklightMode::Fire, speed, brightness).await
        }
        Commands::Ocean { speed, brightness } => {
            run_effect_cmd(BacklightMode::Ocean, speed, brightness).await
        }
        Commands::Prism { speed, brightness } => {
            run_effect_cmd(BacklightMode::Prism, speed, brightness).await
        }
        Commands::Color {
            color,
            hue,
            sat,
            brightness,
        } => {
            let rgb = match color {
                Some(spec) => {
                    let (r, g, b) = parse_color_spec(&spec).map_err(|e| anyhow!(e))?;
                    Some([r, g, b])
                }
                None => None,
            };
            send_ipc(&IpcCommand::SetColor {
                rgb,
                hue,
                saturation: sat,
                brightness,
            })
            .await
        }
        Commands::Set { key, value } => {
            let parsed = value
                .parse::<f64>()
                .map_or_else(|_| json!(value), |n| json!(n));
            send_ipc(&IpcCommand::SetParam { key, value: parsed }).await
        }
        Commands::Nudge { delta } => send_ipc(&IpcCommand::NudgeBrightness { delta }).await,
        Commands::On => {
            send_ipc(&IpcCommand::Power {
                value: PowerAction::On,
            })
            .await
        }
        Commands::Off => {
            send_ipc(&IpcCommand::Power {
                value: PowerAction::Off,
            })
            .await
        }
        Commands::Toggle => {
            send_ipc(&IpcCommand::Power {
                value: PowerAction::Toggle,
            })
            .await
        }
        Commands::Status => send_ipc(&IpcCommand::Status).await,
        Commands::Reconnect => send_ipc(&IpcCommand::Reconnect).await,
        Commands::Daemon | Commands::Discover { .. } | Commands::Setup { .. } => unreachable!(),
    }
}

async fn run_effect_cmd(
    mode: BacklightMode,
    speed: Option<f32>,
    brightness: Option<f32>,
) -> Result<DaemonState> {
    if let Some(sp) = speed {
        send_ipc(&IpcCommand::SetParam {
            key: "speed".into(),
            value: json!(sp),
        })
        .await?;
    }
    if let Some(b) = brightness {
        send_ipc(&IpcCommand::SetParam {
            key: "brightness".into(),
            value: json!(b),
        })
        .await?;
    }
    send_ipc(&IpcCommand::SetMode { mode }).await
}

fn print_state(st: &DaemonState, as_json: bool) -> Result<()> {
    if as_json {
        println!("{}", serde_json::to_string(st)?);
    } else {
        if st.power_pending {
            println!("Updating light — requested settings follow");
        }
        if !st.error.is_empty() {
            println!("{}", st.error);
        }
        if !st.input_error.is_empty() {
            println!("{}", st.input_error);
        }
        let desk = if st.desk_on { "ON" } else { "OFF" };
        let back = if st.back_on {
            format!("ON ({})", st.mode.as_str())
        } else {
            "OFF".to_string()
        };
        println!(
            "{} | Desk: {desk} | Backlight: {back} | color={} | connected={} | capture={}",
            st.name, st.live_hex, st.connected, st.capture_backend
        );
    }
    Ok(())
}

async fn run_setup_wizard(user_code_arg: Option<String>) -> Result<()> {
    let user_code = if let Some(c) = user_code_arg {
        c
    } else {
        print!(
            "Enter your Smart Life / Tuya / Colorpanda User Code (Me -> Settings -> Account & Security -> User Code): "
        );
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        input.trim().to_string()
    };

    send_ipc(&IpcCommand::QrStart { user_code }).await?;
    // stdin can block indefinitely at a prompt. A detached reader lets Ctrl+C
    // release the daemon's pairing session immediately, even mid-selection.
    let (lines, mut input) = mpsc::channel(1);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            if lines.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let result = tokio::select! {
        result = interact_with_pairing(&mut input) => result,
        result = tokio::signal::ctrl_c() => result.map_err(anyhow::Error::from),
    };
    // Release the QR session and any remaining device keys on exit.
    send_ipc(&IpcCommand::QrCancel).await?;
    result
}

async fn prompt(input: &mut mpsc::Receiver<io::Result<String>>, message: &str) -> Result<String> {
    print!("{message} ");
    io::stdout().flush()?;
    Ok(input
        .recv()
        .await
        .transpose()?
        .unwrap_or_default()
        .trim()
        .to_owned())
}

async fn interact_with_pairing(input: &mut mpsc::Receiver<io::Result<String>>) -> Result<()> {
    let mut displayed_qr = false;
    let mut last_message = String::new();
    loop {
        let state = send_ipc(&IpcCommand::Status).await?;
        if state.setup_message != last_message {
            println!("{}", state.setup_message);
            last_message = state.setup_message.clone();
        }
        match state.setup_state.as_str() {
            "waiting_scan" if !displayed_qr => {
                let qr = image::open(&state.qr_path)?.into_luma8();
                // The pairing PNG uses 8-pixel modules. Draw dark ink on a light background.
                for y in (0..qr.height()).step_by(8) {
                    for x in (0..qr.width()).step_by(8) {
                        print!(
                            "{}",
                            if qr.get_pixel(x, y)[0] < 128 {
                                "\x1b[40m  "
                            } else {
                                "\x1b[47m  "
                            }
                        );
                    }
                    println!("\x1b[0m");
                }
                displayed_qr = true;
            }
            "choose_device" => {
                for (i, d) in state.pending_devices.iter().enumerate() {
                    println!("{}  {}  {}", i + 1, d.name, d.suggested_ip);
                }
                let choice = prompt(input, "Light number (Enter to finish):").await?;
                if choice.is_empty() {
                    return Ok(());
                }
                let Some(d) = choice
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|n| state.pending_devices.get(n))
                else {
                    continue;
                };
                let address =
                    prompt(input, &format!("Local IPv4 address [{}]:", d.suggested_ip)).await?;
                let ip = if address.is_empty() {
                    d.suggested_ip.clone()
                } else {
                    address
                };
                if ip.parse::<std::net::Ipv4Addr>().is_err() {
                    println!("Enter a valid IPv4 address.");
                    continue;
                }
                let profile = match prompt(
                    input,
                    "Type: 1 Desk + backlight, 2 RGBCW bulb, 3 RGB strip:",
                )
                .await?
                .as_str()
                {
                    "1" => CliProfile::DualLightBar,
                    "2" => CliProfile::RgbcwBulb,
                    "3" => CliProfile::RgbStrip,
                    _ => continue,
                };
                send_ipc(&IpcCommand::PairDevice {
                    id: d.id.clone(),
                    ip,
                    profile: profile.into(),
                })
                .await?;
            }
            "done" => return Ok(()),
            "error" | "idle" => anyhow::bail!("Pairing ended. {}", state.setup_message),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
