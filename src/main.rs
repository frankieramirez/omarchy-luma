use std::io::{self, Write};
use std::time::Duration;

use anyhow::{Result, anyhow};
use clap::Parser;
use serde_json::json;

use omarchy_luma::cli::{Cli, Commands};
use omarchy_luma::color::parse_color_spec;
use omarchy_luma::config::{BacklightMode, DeviceConfig, DeviceProfile, load_config, save_config};
use omarchy_luma::daemon::run_daemon;
use omarchy_luma::ipc::{DaemonState, IpcCommand, PowerAction, send_ipc};
use omarchy_luma::tuya::TuyaVersion;
use omarchy_luma::tuya::client::detect_version;
use omarchy_luma::tuya::discovery::discover_lan;
use omarchy_luma::tuya::sharing::SharingClient;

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
            send_ipc(&IpcCommand::AddDevice {
                id,
                name,
                ip,
                local_key,
                mac,
                version: TuyaVersion::parse(&version),
                profile: Some(profile.into()),
            })
            .await
        }
        Commands::SelectDevice { id } => send_ipc(&IpcCommand::SelectDevice { id }).await,
        Commands::QrStart { user_code } => send_ipc(&IpcCommand::QrStart { user_code }).await,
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

    let client = SharingClient::new()?;
    let session = client.start_qr_login(&user_code).await?;
    let qr_text = SharingClient::render_qr_terminal(&session.qr_uri)?;
    println!("\nScan this QR code in your app (Me -> Scan icon in top right):\n");
    println!("{qr_text}");
    println!("Waiting for confirmation in app...");

    let mut tokens = None;
    for _ in 0..90 {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if let Some(t) = client.poll_qr_login(&session).await? {
            tokens = Some(t);
            break;
        }
    }
    let tokens = tokens.ok_or_else(|| anyhow!("timed out waiting for QR confirmation"))?;

    println!("Authenticated! Fetching devices & scanning LAN...");
    let cloud_devs = client.fetch_devices(&tokens).await?;
    if cloud_devs.is_empty() {
        return Err(anyhow!("no Tuya devices found in your account"));
    }
    let lan_devs = discover_lan(Duration::from_secs(5)).await;

    let mut cfg = load_config().unwrap_or_default();
    for cd in cloud_devs {
        let ip = if let Some(lan) = lan_devs.iter().find(|l| l.id == cd.id) {
            println!("  Found '{}' ({}) on LAN at {}", cd.name, cd.id, lan.ip);
            lan.ip.clone()
        } else {
            print!(
                "  Found '{}' ({}) — enter its local LAN IP (or leave blank to skip): ",
                cd.name, cd.id
            );
            io::stdout().flush()?;
            let mut ip_in = String::new();
            io::stdin().read_line(&mut ip_in)?;
            let ip_in = ip_in.trim().to_string();
            if ip_in.is_empty() {
                continue;
            }
            ip_in
        };

        let ver = match detect_version(&cd.id, &ip, &cd.local_key).await {
            Ok((v, _)) => {
                println!("    Connected via Tuya v{}!", v.as_str());
                v
            }
            Err(e) => {
                println!("    Warning: could not connect yet ({e}); defaulting to v3.3");
                TuyaVersion::V33
            }
        };

        cfg.upsert_device(DeviceConfig {
            id: cd.id,
            name: cd.name,
            ip,
            mac: None,
            local_key: cd.local_key,
            version: ver,
            profile: DeviceProfile::DualLightBar,
        });
    }

    save_config(&cfg)?;
    println!(
        "Saved configuration to {}",
        omarchy_luma::config::config_path().display()
    );
    Ok(())
}
