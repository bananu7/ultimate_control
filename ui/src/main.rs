// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use ultimate_control::async_driver::{AsyncUcDriver, DEFAULT_ADDR, ParamSender};
use ultimate_control::meters::{KIND_LINE, KIND_MAIN, MeterBlock};
use ultimate_control::types::UcPacket;

const RECONNECT_DELAY: Duration = Duration::from_secs(2);

#[derive(Clone, Serialize, Default)]
struct Status {
    connected: bool,
    endpoint: Option<u16>,
    message: String,
}

#[derive(Default)]
struct Shared {
    status: Status,
    /// Every parameter the device has reported, by path.
    values: HashMap<String, Value>,
    sender: Option<ParamSender>,
}

/// Never held across an await.
#[derive(Default)]
struct Device(Mutex<Shared>);

#[derive(Clone, Serialize)]
struct Snapshot {
    status: Status,
    values: HashMap<String, Value>,
}

#[derive(Clone, Serialize)]
struct ParamUpdate {
    path: String,
    value: f32,
}

/// Peak levels, linear 0..=1, from one `levl` block.
#[derive(Clone, Serialize)]
struct Meters {
    /// Mic 1, mic 2 (pre-fader).
    mic: [f32; 2],
    /// Main L, R.
    main: [f32; 2],
}

impl Meters {
    fn from_block(b: &MeterBlock) -> Option<Meters> {
        if &b.name != b"levl" {
            return None;
        }
        let norm = |v: u16| v as f32 / u16::MAX as f32;
        let line = b.section(KIND_LINE)?;
        let main = b.section(KIND_MAIN)?;
        Some(Meters {
            mic: [norm(*line.first()?), norm(*line.get(1)?)],
            main: [norm(*main.first()?), norm(*main.get(1)?)],
        })
    }
}

#[tauri::command]
fn snapshot(device: State<Device>) -> Snapshot {
    let s = device.0.lock().unwrap();
    Snapshot {
        status: s.status.clone(),
        values: s.values.clone(),
    }
}

/// Send a value; the device broadcasts the change back as a `param` event.
#[tauri::command]
async fn set_param(device: State<'_, Device>, path: String, value: f32) -> Result<(), String> {
    let sender = device.0.lock().unwrap().sender.clone();
    let sender = sender.ok_or("not connected to the device")?;
    sender
        .set_param(&path, value)
        .await
        .map_err(|e| e.to_string())
}

fn set_status(app: &AppHandle, status: Status) {
    let device = app.state::<Device>();
    let mut s = device.0.lock().unwrap();
    if !status.connected {
        s.sender = None;
    }
    s.status = status.clone();
    drop(s);
    let _ = app.emit("status", status);
}

/// One connection: subscribe, publish the state, then forward every change.
/// Returns when the connection drops.
async fn session(app: &AppHandle, addr: &str) -> std::io::Result<()> {
    let mut driver = AsyncUcDriver::connect(addr).await?;
    driver.trace = false;
    let endpoint = driver.subscribe().await?;
    let state = driver.wait_for_state(Duration::from_millis(10)).await?;
    {
        let device = app.state::<Device>();
        let mut s = device.0.lock().unwrap();
        s.values = state.into_iter().map(|p| (p.path, p.value)).collect();
        s.sender = Some(driver.param_sender()?);
    }
    set_status(
        app,
        Status {
            connected: true,
            endpoint: Some(endpoint),
            message: format!("connected, device at endpoint {endpoint:#04x}"),
        },
    );
    let _ = app.emit("snapshot", snapshot(app.state::<Device>()));

    // Ends by itself when the driver (and with it the UDP socket) goes away.
    if let Some(mut meters) = driver.take_meters() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(block) = meters.recv().await {
                if let Some(m) = Meters::from_block(&block) {
                    let _ = app.emit("meters", m);
                }
            }
        });
    }

    while let Some(packet) = driver.next_packet().await {
        if let UcPacket::PV(_, path, value) = packet? {
            app.state::<Device>()
                .0
                .lock()
                .unwrap()
                .values
                .insert(path.clone(), Value::from(value));
            let _ = app.emit("param", ParamUpdate { path, value });
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::ConnectionAborted,
        "connection closed by the service",
    ))
}

async fn run(app: AppHandle, addr: String) {
    loop {
        let err = match session(&app, &addr).await {
            Ok(()) => "disconnected".to_string(),
            Err(e) => e.to_string(),
        };
        set_status(
            &app,
            Status {
                connected: false,
                endpoint: None,
                message: format!("{err}; retrying"),
            },
        );
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

fn main() {
    // UC_ADDR lets the panel reach the service on another machine.
    let addr = std::env::var("UC_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string());

    tauri::Builder::default()
        .manage(Device::default())
        .invoke_handler(tauri::generate_handler![snapshot, set_param])
        .setup(move |app| {
            tauri::async_runtime::spawn(run(app.handle().clone(), addr));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the Ultimate Control panel");
}
