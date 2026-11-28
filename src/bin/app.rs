use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use tokio::time::sleep;
use ultimate_control::async_driver::{AsyncUcDriver, DEFAULT_ADDR};
use ultimate_control::params;

/// Talk to a PreSonus device through Universal Control's UCNET server.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Address of the UCNET server (Universal Control on this machine).
    #[arg(long, default_value = DEFAULT_ADDR)]
    addr: String,

    /// Print every packet sent and received.
    #[arg(short, long)]
    verbose: bool,

    /// Device endpoint address (hex, e.g. 67). Found automatically when omitted.
    #[arg(long, value_parser = parse_hex)]
    endpoint: Option<u16>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Subscribe and print all traffic, reconnecting when the link drops (default).
    Monitor,
    /// Print every parameter path and value the device reports.
    DumpState,
    /// Print a single parameter from the device state.
    Get { param: String },
    /// Set any parameter, e.g. `set line/ch1/volume 0.735`.
    Set { param: String, value: f32 },
    /// Mute the main bus (main/ch1/mute). Use this one to mute.
    MainMute { state: Switch },
    /// Physical mute button state (main/ch1/hardwareMute). The io24 accepts
    /// and then reverts it within ~70 ms, so it does not stay muted.
    HardwareMute { state: Switch },
    /// Mute line channel 1.
    Ch1Mute { state: Switch },
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

impl From<Switch> for f32 {
    fn from(s: Switch) -> f32 {
        match s {
            Switch::On => 1.0,
            Switch::Off => 0.0,
        }
    }
}

const ECHO_WAIT: Duration = Duration::from_secs(2);
const STATE_WAIT: Duration = Duration::from_secs(5);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

fn parse_hex(s: &str) -> Result<u16, String> {
    u16::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|e| e.to_string())
}

async fn connect(cli: &Cli) -> std::io::Result<AsyncUcDriver> {
    let mut driver = AsyncUcDriver::connect(&cli.addr).await?;
    driver.trace = cli.verbose;
    if let Some(ep) = cli.endpoint {
        driver.set_device_endpoint(ep);
    }
    let ep = driver.subscribe().await?;
    if cli.verbose {
        println!("Device found at endpoint {ep:#04x}");
    }
    Ok(driver)
}

async fn set(cli: &Cli, param: &str, value: f32) -> std::io::Result<()> {
    let mut driver = connect(cli).await?;
    let echoed = driver.set_param_confirmed(param, value, ECHO_WAIT).await?;
    println!("{param} = {echoed} (confirmed by device)");
    Ok(())
}

async fn monitor(cli: &Cli) {
    loop {
        match AsyncUcDriver::connect(&cli.addr).await {
            Ok(mut driver) => {
                driver.trace = true;
                if let Some(ep) = cli.endpoint {
                    driver.set_device_endpoint(ep);
                }
                println!("Connected to {}", cli.addr);
                match driver.subscribe().await {
                    Ok(ep) => {
                        println!("Device found at endpoint {ep:#04x}");
                        driver.read_response().await;
                    }
                    Err(e) => println!("Subscribe failed: {e}"),
                }
                println!("Disconnected, retrying in {RECONNECT_DELAY:?}");
            }
            Err(e) => println!(
                "Connect to {} failed: {e}, retrying in {RECONNECT_DELAY:?}",
                cli.addr
            ),
        }
        sleep(RECONNECT_DELAY).await;
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let cli = Cli::parse();

    match cli.command.as_ref().unwrap_or(&Command::Monitor) {
        Command::Monitor => monitor(&cli).await,
        Command::DumpState => {
            let mut driver = connect(&cli).await?;
            for p in driver.wait_for_state(STATE_WAIT).await? {
                println!("{} = {}", p.path, p.value);
            }
        }
        Command::Get { param } => {
            let mut driver = connect(&cli).await?;
            let state = driver.wait_for_state(STATE_WAIT).await?;
            match state.iter().find(|p| &p.path == param) {
                Some(p) => println!("{} = {}", p.path, p.value),
                None => {
                    eprintln!("{param} not found; `dump-state` lists everything");
                    std::process::exit(1);
                }
            }
        }
        Command::Set { param, value } => set(&cli, param, *value).await?,
        Command::MainMute { state } => set(&cli, params::MAIN_MUTE, (*state).into()).await?,
        Command::HardwareMute { state } => {
            set(&cli, params::HARDWARE_MUTE, (*state).into()).await?
        }
        Command::Ch1Mute { state } => set(&cli, params::CH1_MUTE, (*state).into()).await?,
    }

    Ok(())
}
